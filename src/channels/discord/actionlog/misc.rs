//! Channel, role and server changes. Discord sends complete emoji and sticker
//! collections, so keep the previous collections to identify what changed.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::{Arc, LazyLock, Mutex};

use serenity::all::{
    ChannelId, ChannelType, Context, CreateEmbed, CreateEmbedFooter, Emoji, EmojiId, Guild,
    GuildChannel, GuildId, PartialGuild, PartialGuildChannel, PermissionOverwrite,
    PermissionOverwriteType, Permissions, Role, RoleId, Sticker, StickerId, Timestamp,
};

use super::{BLUE, GREEN, Kind, Post, RED, destination, submit};

const UNKNOWN: &str = "(not known — sent before the bot was watching)";

#[derive(Default)]
struct GuildSnapshot {
    emojis: Option<Arc<HashMap<EmojiId, Emoji>>>,
    stickers: Option<Arc<HashMap<StickerId, Sticker>>>,
    server: Option<ServerDetails>,
}

#[derive(Clone, PartialEq, Eq)]
struct ServerDetails {
    name: String,
    icon: Option<String>,
}

static SNAPSHOTS: LazyLock<Mutex<HashMap<GuildId, GuildSnapshot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(in crate::channels::discord) fn seed_guild(guild: &Guild) {
    let snapshot = GuildSnapshot {
        emojis: Some(Arc::new(guild.emojis.clone())),
        stickers: Some(Arc::new(guild.stickers.clone())),
        server: Some(ServerDetails {
            name: guild.name.clone(),
            icon: guild.icon_url(),
        }),
    };
    SNAPSHOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(guild.id, snapshot);
}

pub(in crate::channels::discord) fn forget_guild(guild: GuildId) {
    SNAPSHOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&guild);
}

fn embed(title: &str, id: u64, colour: u32, description: impl Into<String>) -> CreateEmbed {
    CreateEmbed::new()
        .title(title)
        .description(description)
        .colour(colour)
        .footer(CreateEmbedFooter::new(format!("ID: {id}")))
        .timestamp(Timestamp::now())
}

fn display_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' | '`' | '*' | '_' | '~' | '|' | '[' | ']' | '<' | '>' | '#' => {
                escaped.push('\\');
                escaped.push(character);
            }
            '\n' | '\r' => escaped.push(' '),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn changed<T: PartialEq>(
    lines: &mut Vec<String>,
    label: &str,
    before: T,
    after: T,
    format: impl Fn(T) -> String,
) {
    if before != after {
        lines.push(format!("{label}: {} > {}", format(before), format(after)));
    }
}

fn option_text(value: Option<&str>) -> String {
    value.filter(|value| !value.is_empty()).map_or_else(
        || "None".into(),
        |value| clip_text(display_text(value), 490),
    )
}

fn enabled(value: bool) -> String {
    if value { "Yes" } else { "No" }.into()
}

fn channel_ref(channel: Option<ChannelId>) -> String {
    channel.map_or_else(|| "None".into(), |id| format!("<#{id}>"))
}

fn channel_created(channel: &GuildChannel) -> CreateEmbed {
    embed(
        "Channel Created",
        channel.id.get(),
        GREEN,
        format!("<#{}> was created", channel.id),
    )
}

fn channel_deleted(channel: &GuildChannel) -> CreateEmbed {
    embed(
        "Channel Deleted",
        channel.id.get(),
        RED,
        format!("**#{}** was deleted", display_text(&channel.name)),
    )
}

fn thread_deleted(thread: &PartialGuildChannel, before: Option<&GuildChannel>) -> CreateEmbed {
    before.map_or_else(
        || {
            embed(
                "Channel Deleted",
                thread.id.get(),
                RED,
                format!(
                    "Thread `{}` in <#{}> was deleted",
                    thread.id, thread.parent_id
                ),
            )
        },
        channel_deleted,
    )
}

fn channel_changed(before: Option<&GuildChannel>, after: &GuildChannel) -> Vec<CreateEmbed> {
    let heading = format!("<#{}> was updated", after.id);
    let Some(before) = before else {
        return vec![
            embed("Channel Updated", after.id.get(), BLUE, heading).field("Before", UNKNOWN, false),
        ];
    };

    let mut lines = Vec::new();
    changed(
        &mut lines,
        "Name",
        before.name.as_str(),
        after.name.as_str(),
        display_text,
    );
    changed(
        &mut lines,
        "Topic",
        before.topic.as_deref(),
        after.topic.as_deref(),
        option_text,
    );
    changed(
        &mut lines,
        "Slowmode",
        before.rate_limit_per_user.unwrap_or_default(),
        after.rate_limit_per_user.unwrap_or_default(),
        |seconds| format!("{seconds}s"),
    );
    changed(&mut lines, "NSFW", before.nsfw, after.nsfw, enabled);
    let parent_label = match after.kind {
        ChannelType::PublicThread | ChannelType::PrivateThread | ChannelType::NewsThread => {
            "Parent channel"
        }
        _ => "Category",
    };
    changed(
        &mut lines,
        parent_label,
        before.parent_id,
        after.parent_id,
        channel_ref,
    );
    let mut embeds = Vec::new();
    if !lines.is_empty() {
        embeds.push(add_lines(
            embed("Channel Updated", after.id.get(), BLUE, heading),
            "Changes",
            lines,
        ));
    }

    let mut overwrites =
        BTreeMap::<_, (Option<&PermissionOverwrite>, Option<&PermissionOverwrite>)>::new();
    for overwrite in &before.permission_overwrites {
        if let Some(target) = overwrite_target(overwrite.kind) {
            overwrites.entry(target).or_default().0 = Some(overwrite);
        }
    }
    for overwrite in &after.permission_overwrites {
        if let Some(target) = overwrite_target(overwrite.kind) {
            overwrites.entry(target).or_default().1 = Some(overwrite);
        }
    }
    for ((is_role, id), (old, new)) in overwrites {
        let lines = overwrite_changes(old, new);
        if lines.is_empty() {
            continue;
        }
        let target = if is_role {
            format!("<@&{id}>")
        } else {
            format!("<@{id}>")
        };
        let heading = format!("Permissions changed for {target} in <#{}>:", after.id);
        embeds.push(add_lines(
            embed("Channel Updated", after.id.get(), BLUE, heading),
            "Changes",
            lines,
        ));
    }
    embeds
}

fn overwrite_target(target: PermissionOverwriteType) -> Option<(bool, u64)> {
    match target {
        PermissionOverwriteType::Member(id) => Some((false, id.get())),
        PermissionOverwriteType::Role(id) => Some((true, id.get())),
        _ => None,
    }
}

fn overwrite_value(
    overwrite: Option<&PermissionOverwrite>,
    permission: Permissions,
) -> &'static str {
    match overwrite {
        Some(overwrite) if overwrite.allow.contains(permission) => "✅ allowed",
        Some(overwrite) if overwrite.deny.contains(permission) => "❌ denied",
        _ => "⬜ neutral",
    }
}

fn permissions(overwrite: Option<&PermissionOverwrite>) -> Permissions {
    overwrite.map_or(Permissions::empty(), |overwrite| {
        overwrite.allow | overwrite.deny
    })
}

fn permission_bits(set: Permissions) -> impl Iterator<Item = (Permissions, String)> {
    (0..u64::BITS).filter_map(move |bit| {
        let permission = Permissions::from_bits_retain(1 << bit);
        set.contains(permission).then(|| {
            let name = permission
                .get_permission_names()
                .first()
                .map_or_else(|| format!("Permission bit {bit}"), ToString::to_string);
            (permission, name)
        })
    })
}

fn overwrite_changes(
    before: Option<&PermissionOverwrite>,
    after: Option<&PermissionOverwrite>,
) -> Vec<String> {
    permission_bits(permissions(before) | permissions(after))
        .filter_map(|(permission, name)| {
            let old = overwrite_value(before, permission);
            let new = overwrite_value(after, permission);
            (old != new).then(|| format!("• {name}: {old} → {new}"))
        })
        .collect()
}

fn clip_text(mut text: String, limit: usize) -> String {
    if text.encode_utf16().count() <= limit {
        return text;
    }
    let mut remaining = limit - 1;
    for (index, character) in text.char_indices() {
        if character.len_utf16() > remaining {
            text.truncate(index);
            break;
        }
        remaining -= character.len_utf16();
    }
    text.push('…');
    text
}

fn add_lines(mut embed: CreateEmbed, name: &str, lines: Vec<String>) -> CreateEmbed {
    let mut field = String::new();
    let mut fields = 0;
    for line in lines {
        let line = clip_text(line, 1024);
        if !field.is_empty()
            && field.encode_utf16().count() + 1 + line.encode_utf16().count() > 1024
        {
            if fields == 4 {
                return embed.field(name, clip_text(format!("{field}\n{line}"), 1024), false);
            }
            embed = embed.field(name, std::mem::take(&mut field), false);
            fields += 1;
        }
        if !field.is_empty() {
            field.push('\n');
        }
        field.push_str(&line);
    }
    if !field.is_empty() {
        embed = embed.field(name, field, false);
    }
    embed
}

fn role_created(role: &Role) -> CreateEmbed {
    embed(
        "Role Created",
        role.id.get(),
        GREEN,
        format!("Role {} was created", display_text(&role.name)),
    )
}

fn role_deleted(id: RoleId, role: Option<&Role>) -> CreateEmbed {
    let name = role.map_or_else(|| UNKNOWN.into(), |role| display_text(&role.name));
    embed(
        "Role Deleted",
        id.get(),
        RED,
        format!("Role {name} was deleted"),
    )
}

fn role_changed(before: Option<&Role>, after: &Role) -> Option<CreateEmbed> {
    let heading = format!("Role {} Changed", display_text(&after.name));
    let Some(before) = before else {
        return Some(
            embed("Role Updated", after.id.get(), BLUE, heading).field("Before", UNKNOWN, false),
        );
    };

    let mut lines = Vec::new();
    changed(
        &mut lines,
        "Name",
        before.name.as_str(),
        after.name.as_str(),
        display_text,
    );
    if before.colour != after.colour {
        lines.push(format!(
            "Colour: {heading}: #{:06x} > #{:06x}",
            before.colour.0, after.colour.0
        ));
    }
    let colour = |value: Option<serenity::all::Colour>| {
        value.map_or_else(|| "None".into(), |colour| format!("#{:06x}", colour.0))
    };
    changed(
        &mut lines,
        "Secondary colour",
        before.colours.secondary_colour,
        after.colours.secondary_colour,
        colour,
    );
    changed(
        &mut lines,
        "Tertiary colour",
        before.colours.tertiary_colour,
        after.colours.tertiary_colour,
        colour,
    );
    if before.permissions != after.permissions {
        let added = permission_bits(after.permissions - before.permissions)
            .map(|(_, name)| name)
            .collect::<Vec<_>>()
            .join(", ");
        let removed = permission_bits(before.permissions - after.permissions)
            .map(|(_, name)| name)
            .collect::<Vec<_>>()
            .join(", ");
        let mut parts = Vec::new();
        if !added.is_empty() {
            parts.push(format!("added {added}"));
        }
        if !removed.is_empty() {
            parts.push(format!("removed {removed}"));
        }
        lines.push(format!("Permissions: {}", parts.join(" · ")));
    }
    changed(&mut lines, "Hoist", before.hoist, after.hoist, enabled);
    changed(
        &mut lines,
        "Mentionable",
        before.mentionable,
        after.mentionable,
        enabled,
    );
    (!lines.is_empty()).then(|| {
        add_lines(
            embed("Role Updated", after.id.get(), BLUE, heading),
            "Changes",
            lines,
        )
    })
}

fn emoji_created(emoji: &Emoji) -> CreateEmbed {
    embed(
        "Emoji Created",
        emoji.id.get(),
        GREEN,
        format!(":{}: was created", display_text(&emoji.name)),
    )
    .thumbnail(emoji.url())
}

fn emoji_deleted(emoji: &Emoji) -> CreateEmbed {
    embed(
        "Emoji Deleted",
        emoji.id.get(),
        RED,
        format!(":{}: was deleted", display_text(&emoji.name)),
    )
    .thumbnail(emoji.url())
}

fn emoji_changed(before: &Emoji, after: &Emoji) -> Option<CreateEmbed> {
    let name = display_text(&after.name);
    let description = if before.name == after.name {
        format!(":{name}: was updated")
    } else {
        format!(":{}: was changed to :{name}:", display_text(&before.name))
    };
    let mut lines = Vec::new();
    changed(
        &mut lines,
        "Available",
        before.available,
        after.available,
        enabled,
    );
    if before.roles.len() != after.roles.len()
        || before.roles.iter().any(|id| !after.roles.contains(id))
    {
        let format_roles = |roles: &[RoleId]| {
            if roles.is_empty() {
                "Everyone".into()
            } else {
                clip_text(
                    roles
                        .iter()
                        .map(|id| format!("<@&{id}>"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    490,
                )
            }
        };
        lines.push(format!(
            "Usable by: {} > {}",
            format_roles(&before.roles),
            format_roles(&after.roles)
        ));
    }
    if before.name == after.name && lines.is_empty() {
        return None;
    }
    Some(add_lines(
        embed("Emoji Updated", after.id.get(), BLUE, description).thumbnail(after.url()),
        "Changes",
        lines,
    ))
}

fn sticker_embed(title: &str, sticker: &Sticker, colour: u32, description: String) -> CreateEmbed {
    let result = embed(title, sticker.id.get(), colour, description);
    // A Lottie sticker URL points at animation JSON, which Discord won't render as a thumbnail.
    match sticker.image_url().filter(|url| !url.ends_with(".json")) {
        Some(url) => result.thumbnail(url),
        None => result,
    }
}

fn sticker_created(sticker: &Sticker) -> CreateEmbed {
    sticker_embed(
        "Sticker Created",
        sticker,
        GREEN,
        format!("**{}** was created", display_text(&sticker.name)),
    )
}

fn sticker_deleted(sticker: &Sticker) -> CreateEmbed {
    sticker_embed(
        "Sticker Deleted",
        sticker,
        RED,
        format!("**{}** was deleted", display_text(&sticker.name)),
    )
}

fn sticker_changed(before: &Sticker, after: &Sticker) -> Option<CreateEmbed> {
    let mut lines = Vec::new();
    changed(
        &mut lines,
        "Name",
        before.name.as_str(),
        after.name.as_str(),
        display_text,
    );
    changed(
        &mut lines,
        "Description",
        before.description.as_deref(),
        after.description.as_deref(),
        option_text,
    );
    changed(
        &mut lines,
        "Tags",
        before.tags.as_slice(),
        after.tags.as_slice(),
        |tags| {
            if tags.is_empty() {
                "None".into()
            } else {
                display_text(&tags.join(", "))
            }
        },
    );
    changed(
        &mut lines,
        "Available",
        before.available,
        after.available,
        enabled,
    );
    (!lines.is_empty()).then(|| {
        let description = format!("**{}** was updated", display_text(&after.name));
        add_lines(
            sticker_embed("Sticker Updated", after, BLUE, description),
            "Changes",
            lines,
        )
    })
}

fn server_changed(
    guild: GuildId,
    before: Option<&ServerDetails>,
    after: &ServerDetails,
) -> Option<CreateEmbed> {
    let before = before?;
    if before == after {
        return None;
    }
    let description = format!("**{}** was updated", display_text(&after.name));
    let mut result = embed("Server Updated", guild.get(), BLUE, description);
    if before.name != after.name {
        result = result.field(
            "Name",
            format!(
                "{} > {}",
                display_text(&before.name),
                display_text(&after.name)
            ),
            false,
        );
    }
    if before.icon != after.icon {
        let old = before
            .icon
            .as_ref()
            .map_or_else(|| "None".into(), |url| format!("[Before]({url})"));
        let new = after
            .icon
            .as_ref()
            .map_or_else(|| "None".into(), |url| format!("[After]({url})"));
        result = result.field("Icon", format!("{old} > {new}"), false);
        if let Some(url) = &after.icon {
            result = result.thumbnail(url);
        }
    }
    Some(result)
}

pub(in crate::channels::discord) fn on_channel_create(ctx: &Context, channel: GuildChannel) {
    if let Some(dest) = destination(Kind::ChannelCreated, None) {
        submit(
            ctx,
            channel.guild_id,
            dest,
            Post::embed(channel_created(&channel)),
        );
    }
}

pub(in crate::channels::discord) fn on_channel_delete(ctx: &Context, channel: GuildChannel) {
    if let Some(dest) = destination(Kind::ChannelDeleted, None) {
        submit(
            ctx,
            channel.guild_id,
            dest,
            Post::embed(channel_deleted(&channel)),
        );
    }
}

pub(in crate::channels::discord) fn on_thread_delete(
    ctx: &Context,
    thread: PartialGuildChannel,
    full: Option<GuildChannel>,
) {
    if let Some(dest) = destination(Kind::ChannelDeleted, None) {
        submit(
            ctx,
            thread.guild_id,
            dest,
            Post::embed(thread_deleted(&thread, full.as_ref())),
        );
    }
}

pub(in crate::channels::discord) fn on_channel_update(
    ctx: &Context,
    before: Option<GuildChannel>,
    after: GuildChannel,
) {
    let Some(dest) = destination(Kind::ChannelUpdated, None) else {
        return;
    };
    let ctx = ctx.clone();
    tokio::spawn(async move {
        for embed in channel_changed(before.as_ref(), &after) {
            submit(&ctx, after.guild_id, dest, Post::embed(embed));
        }
    });
}

pub(in crate::channels::discord) fn on_role_create(ctx: &Context, role: Role) {
    if let Some(dest) = destination(Kind::RoleCreated, None) {
        submit(ctx, role.guild_id, dest, Post::embed(role_created(&role)));
    }
}

pub(in crate::channels::discord) fn on_role_delete(
    ctx: &Context,
    guild: GuildId,
    id: RoleId,
    role: Option<Role>,
) {
    if let Some(dest) = destination(Kind::RoleDeleted, None) {
        submit(
            ctx,
            guild,
            dest,
            Post::embed(role_deleted(id, role.as_ref())),
        );
    }
}

pub(in crate::channels::discord) fn on_role_update(
    ctx: &Context,
    before: Option<Role>,
    after: Role,
) {
    let Some(dest) = destination(Kind::RoleUpdated, None) else {
        return;
    };
    let ctx = ctx.clone();
    tokio::spawn(async move {
        if let Some(embed) = role_changed(before.as_ref(), &after) {
            submit(&ctx, after.guild_id, dest, Post::embed(embed));
        }
    });
}

enum CollectionChange<'a, Item> {
    Created(&'a Item),
    Updated(&'a Item, &'a Item),
    Deleted(&'a Item),
}

fn collection_changes<'a, Id: Ord + Hash, Item>(
    before: &'a HashMap<Id, Item>,
    after: &'a HashMap<Id, Item>,
) -> impl Iterator<Item = CollectionChange<'a, Item>> {
    let mut ids: Vec<_> = before.keys().chain(after.keys()).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
        .filter_map(move |id| match (before.get(id), after.get(id)) {
            (None, Some(new)) => Some(CollectionChange::Created(new)),
            (Some(old), Some(new)) => Some(CollectionChange::Updated(old, new)),
            (Some(old), None) => Some(CollectionChange::Deleted(old)),
            (None, None) => None,
        })
}

fn submit_collection_change(
    ctx: &Context,
    guild: GuildId,
    dest: Option<ChannelId>,
    build: impl FnOnce() -> Option<CreateEmbed>,
) {
    if let Some(dest) = dest
        && let Some(embed) = build()
    {
        submit(ctx, guild, dest, Post::embed(embed));
    }
}

pub(in crate::channels::discord) fn on_emojis_update(
    ctx: &Context,
    guild: GuildId,
    current: HashMap<EmojiId, Emoji>,
) {
    let current = Arc::new(current);
    let previous = SNAPSHOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .entry(guild)
        .or_default()
        .emojis
        .replace(Arc::clone(&current));
    let Some(previous) = previous else { return };
    let [create, update, delete] = [Kind::EmojiCreated, Kind::EmojiUpdated, Kind::EmojiDeleted]
        .map(|kind| destination(kind, None));
    if create.is_none() && update.is_none() && delete.is_none() {
        return;
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        for change in collection_changes(&previous, &current) {
            match change {
                CollectionChange::Created(new) => {
                    submit_collection_change(&ctx, guild, create, || Some(emoji_created(new)))
                }
                CollectionChange::Updated(old, new) => {
                    submit_collection_change(&ctx, guild, update, || emoji_changed(old, new))
                }
                CollectionChange::Deleted(old) => {
                    submit_collection_change(&ctx, guild, delete, || Some(emoji_deleted(old)))
                }
            }
        }
    });
}

pub(in crate::channels::discord) fn on_stickers_update(
    ctx: &Context,
    guild: GuildId,
    current: HashMap<StickerId, Sticker>,
) {
    let current = Arc::new(current);
    let previous = SNAPSHOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .entry(guild)
        .or_default()
        .stickers
        .replace(Arc::clone(&current));
    let Some(previous) = previous else { return };
    let [create, update, delete] = [
        Kind::StickerCreated,
        Kind::StickerUpdated,
        Kind::StickerDeleted,
    ]
    .map(|kind| destination(kind, None));
    if create.is_none() && update.is_none() && delete.is_none() {
        return;
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        for change in collection_changes(&previous, &current) {
            match change {
                CollectionChange::Created(new) => {
                    submit_collection_change(&ctx, guild, create, || Some(sticker_created(new)))
                }
                CollectionChange::Updated(old, new) => {
                    submit_collection_change(&ctx, guild, update, || sticker_changed(old, new))
                }
                CollectionChange::Deleted(old) => {
                    submit_collection_change(&ctx, guild, delete, || Some(sticker_deleted(old)))
                }
            }
        }
    });
}

pub(in crate::channels::discord) fn on_guild_update(
    ctx: &Context,
    before: Option<Guild>,
    after: PartialGuild,
) {
    let after_details = ServerDetails {
        name: after.name.clone(),
        icon: after.icon_url(),
    };
    let previous = SNAPSHOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .entry(after.id)
        .or_default()
        .server
        .replace(after_details.clone());
    let Some(dest) = destination(Kind::GuildUpdated, None) else {
        return;
    };
    let previous = previous.or_else(|| {
        before.map(|guild| ServerDetails {
            icon: guild.icon_url(),
            name: guild.name,
        })
    });
    if let Some(embed) = server_changed(after.id, previous.as_ref(), &after_details) {
        submit(ctx, after.id, dest, Post::embed(embed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json, to_value};
    use serenity::all::UserId;

    fn as_json(embed: CreateEmbed) -> Value {
        to_value(embed).unwrap()
    }

    fn assert_layout(embed: &Value, title: &str, id: u64, colour: u32) {
        assert_eq!(embed["title"], title);
        assert_eq!(embed["footer"]["text"], format!("ID: {id}"));
        assert_eq!(embed["color"], colour);
        assert!(embed["timestamp"].is_string());
    }

    #[test]
    fn channel_lifecycle_and_attributes() {
        let mut before = GuildChannel::default();
        before.id = ChannelId::new(11);
        before.name = "original".into();
        before.topic = Some("original topic".into());
        let mut after = before.clone();
        after.name = "new-name".into();
        after.topic = Some("new topic".into());
        after.rate_limit_per_user = Some(5);
        after.nsfw = true;
        after.parent_id = Some(ChannelId::new(21));

        assert_layout(
            &as_json(channel_created(&before)),
            "Channel Created",
            11,
            GREEN,
        );
        assert_layout(
            &as_json(channel_deleted(&before)),
            "Channel Deleted",
            11,
            RED,
        );
        assert!(channel_changed(Some(&after), &after).is_empty());
        let updates = channel_changed(Some(&before), &after);
        let embed = as_json(updates.into_iter().next().unwrap());
        assert_layout(&embed, "Channel Updated", 11, BLUE);
        assert_eq!(
            embed["fields"][0]["value"],
            "Name: original > new-name\nTopic: original topic > new topic\nSlowmode: 0s > 5s\nNSFW: No > Yes\nCategory: None > <#21>"
        );
        let unknown = as_json(channel_changed(None, &after).remove(0));
        assert_eq!(unknown["fields"][0]["value"], UNKNOWN);
        let thread: PartialGuildChannel = serde_json::from_value(json!({
            "id": "11", "guild_id": "44", "parent_id": "21", "type": 11
        }))
        .unwrap();
        let deleted = as_json(thread_deleted(&thread, None));
        assert_layout(&deleted, "Channel Deleted", 11, RED);
        assert_eq!(deleted["description"], "Thread `11` in <#21> was deleted");
    }

    #[test]
    fn overwrites_name_the_target_and_show_all_three_states() {
        let mut before = GuildChannel::default();
        before.id = ChannelId::new(11);
        before.permission_overwrites = vec![
            PermissionOverwrite {
                allow: Permissions::VIEW_CHANNEL,
                deny: Permissions::SEND_MESSAGES,
                kind: PermissionOverwriteType::Role(RoleId::new(22)),
            },
            PermissionOverwrite {
                allow: Permissions::empty(),
                deny: Permissions::CONNECT,
                kind: PermissionOverwriteType::Member(UserId::new(33)),
            },
        ];
        let mut after = before.clone();
        after.permission_overwrites.swap_remove(1);
        after.permission_overwrites[0].allow = Permissions::SEND_MESSAGES;
        after.permission_overwrites[0].deny = Permissions::VIEW_CHANNEL;
        let changes: Vec<_> = channel_changed(Some(&before), &after)
            .into_iter()
            .map(as_json)
            .collect();
        assert_eq!(changes.len(), 2);
        assert_eq!(
            changes[0]["description"],
            "Permissions changed for <@33> in <#11>:"
        );
        assert_eq!(
            changes[0]["fields"][0]["value"],
            "• Connect: ❌ denied → ⬜ neutral"
        );
        assert_eq!(
            changes[1]["description"],
            "Permissions changed for <@&22> in <#11>:"
        );
        assert_eq!(
            changes[1]["fields"][0]["value"],
            "• View Channel: ✅ allowed → ❌ denied\n• Send Messages: ❌ denied → ✅ allowed"
        );
    }

    #[test]
    fn role_lifecycle_and_attributes() {
        let before: Role = serde_json::from_value(json!({
            "id": "11", "name": "Blu old", "color": 0x010177, "colors": {"primary_color": 0x010177},
            "hoist": false, "managed": false, "mentionable": true, "permissions": "0", "position": 1
        }))
        .unwrap();
        let mut after = before.clone();
        after.name = "Blu".into();
        after.colour = 0xbca896.into();
        after.permissions = Permissions::CONNECT;
        after.hoist = true;
        after.mentionable = false;
        assert_layout(&as_json(role_created(&before)), "Role Created", 11, GREEN);
        assert_layout(
            &as_json(role_deleted(before.id, Some(&before))),
            "Role Deleted",
            11,
            RED,
        );
        assert_layout(
            &as_json(role_deleted(before.id, None)),
            "Role Deleted",
            11,
            RED,
        );
        let update = as_json(role_changed(Some(&before), &after).unwrap());
        assert_layout(&update, "Role Updated", 11, BLUE);
        assert_eq!(
            update["fields"][0]["value"],
            "Name: Blu old > Blu\nColour: Role Blu Changed: #010177 > #bca896\nPermissions: added Connect\nHoist: No > Yes\nMentionable: Yes > No"
        );
        assert!(role_changed(Some(&after), &after).is_none());
        let unknown = as_json(role_changed(None, &after).unwrap());
        assert_eq!(unknown["fields"][0]["value"], UNKNOWN);
    }

    #[test]
    fn emoji_lifecycle_uses_snapshot_ids_and_shows_the_image() {
        let old: Emoji =
            serde_json::from_value(json!({"id": "11", "name": "old", "animated": true})).unwrap();
        let mut renamed = old.clone();
        renamed.name = "new".into();
        let created: Emoji =
            serde_json::from_value(json!({"id": "22", "name": "different"})).unwrap();
        let deleted: Emoji =
            serde_json::from_value(json!({"id": "33", "name": "removed"})).unwrap();
        let before = HashMap::from([(old.id, old), (deleted.id, deleted)]);
        let after = HashMap::from([(renamed.id, renamed), (created.id, created)]);
        let embeds: Vec<_> = collection_changes(&before, &after)
            .map(|change| {
                as_json(match change {
                    CollectionChange::Created(emoji) => emoji_created(emoji),
                    CollectionChange::Updated(old, new) => emoji_changed(old, new).unwrap(),
                    CollectionChange::Deleted(emoji) => emoji_deleted(emoji),
                })
            })
            .collect();
        assert_eq!(embeds.len(), 3);
        assert_layout(&embeds[0], "Emoji Updated", 11, BLUE);
        assert_eq!(embeds[0]["description"], ":old: was changed to :new:");
        assert!(
            embeds[0]["thumbnail"]["url"]
                .as_str()
                .unwrap()
                .ends_with("/emojis/11.gif")
        );
        assert_layout(&embeds[1], "Emoji Created", 22, GREEN);
        assert!(
            embeds[1]["thumbnail"]["url"]
                .as_str()
                .unwrap()
                .ends_with("/emojis/22.png")
        );
        assert_layout(&embeds[2], "Emoji Deleted", 33, RED);
        assert!(
            embeds[2]["thumbnail"]["url"]
                .as_str()
                .unwrap()
                .ends_with("/emojis/33.png")
        );
    }

    #[test]
    fn sticker_lifecycle_and_attributes() {
        let before: Sticker = serde_json::from_value(json!({
            "id": "11", "name": "old", "tags": "😊", "type": 2, "format_type": 1, "available": true
        }))
        .unwrap();
        let mut after = before.clone();
        after.name = "new".into();
        after.description = Some("A description".into());
        after.tags = vec!["🤩".into()];
        assert_layout(
            &as_json(sticker_created(&before)),
            "Sticker Created",
            11,
            GREEN,
        );
        assert_layout(
            &as_json(sticker_deleted(&before)),
            "Sticker Deleted",
            11,
            RED,
        );
        let embed = as_json(sticker_changed(&before, &after).unwrap());
        assert_layout(&embed, "Sticker Updated", 11, BLUE);
        assert_eq!(
            embed["fields"][0]["value"],
            "Name: old > new\nDescription: None > A description\nTags: 😊 > 🤩"
        );
        assert!(sticker_changed(&after, &after).is_none());
    }

    #[test]
    fn server_name_and_icon_changes() {
        let before = ServerDetails {
            name: "Old Name".into(),
            icon: None,
        };
        let after = ServerDetails {
            name: "New Name".into(),
            icon: Some("https://example.com/new.png".into()),
        };
        let update = as_json(server_changed(GuildId::new(11), Some(&before), &after).unwrap());
        assert_layout(&update, "Server Updated", 11, BLUE);
        assert_eq!(update["fields"][0]["value"], "Old Name > New Name");
        assert_eq!(
            update["fields"][1]["value"],
            "None > [After](https://example.com/new.png)"
        );
        assert_eq!(update["thumbnail"]["url"], "https://example.com/new.png");
        assert!(server_changed(GuildId::new(11), Some(&after), &after).is_none());
    }

    #[test]
    fn field_limits_allow_unicode_and_preserve_before_and_after() {
        let mut before = GuildChannel::default();
        before.topic = Some("😁".repeat(1024));
        let mut after = before.clone();
        after.topic = Some("🌊".repeat(1024));
        let embed = as_json(channel_changed(Some(&before), &after).remove(0));
        let text = embed["fields"][0]["value"].as_str().unwrap();
        assert!(text.encode_utf16().count() <= 1024);
        assert!(text.contains("… > 🌊"));
        assert!(text.ends_with('…'));
    }
}
