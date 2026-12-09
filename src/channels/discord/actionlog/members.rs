//! Member, voice, ban and invite entries from Discord gateway events.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serenity::all::{
    AuditLogEntry, ChannelId, Context, CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter,
    CurrentUser, GuildId, GuildMemberUpdateEvent, InviteCreateEvent, InviteDeleteEvent, Member,
    RoleId, Timestamp, User, UserId, VoiceState,
};
use serenity::model::guild::audit_log::{Action, Change, MemberAction};

use super::{BLUE, GREEN, Kind, Post, RED, destination, submit};
use crate::channels::discord::{modcmd, modcmd_store::Case};

const UNKNOWN: &str = "(not known — sent before the bot was watching)";
const AUDIT_WAIT: Duration = Duration::from_millis(1250);
const AUDIT_WINDOW_SECS: u64 = 5;
const RECENT_AUDIT_LIMIT: usize = 512;
const DAY: i64 = 86_400;

static AUDIT: Mutex<VecDeque<(GuildId, AuditLogEntry)>> = Mutex::new(VecDeque::new());

fn member_embed(user: &User, face: String, at: Timestamp, colour: u32) -> CreateEmbed {
    CreateEmbed::new()
        .author(CreateEmbedAuthor::new(&user.name).icon_url(face))
        .colour(colour)
        .footer(CreateEmbedFooter::new(format!("ID: {}", user.id)))
        .timestamp(at)
}

fn duration_text(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (value, unit) = if seconds >= DAY {
        (seconds / DAY, "day")
    } else if seconds >= 3600 {
        (seconds / 3600, "hour")
    } else if seconds >= 60 {
        (seconds / 60, "minute")
    } else {
        (seconds, "second")
    };
    let plural = if value == 1 { "" } else { "s" };
    format!("{value} {unit}{plural}")
}

fn truncate(text: &str, limit: usize) -> String {
    if text.encode_utf16().count() <= limit {
        return text.into();
    }
    let mut remaining = limit.saturating_sub(1);
    let mut result: String = text
        .chars()
        .take_while(|character| {
            let units = character.len_utf16();
            if units > remaining {
                return false;
            }
            remaining -= units;
            true
        })
        .collect();
    result.push('…');
    result
}

fn markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(
            character,
            '\\' | '*' | '_' | '`' | '~' | '|' | '<' | '>' | '[' | ']' | '#' | '-'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn role_text(roles: impl Iterator<Item = String>) -> String {
    let mut names = String::new();
    let mut length = 0;
    for name in roles {
        let separator = if names.is_empty() { "" } else { ", " };
        length += separator.len() + name.encode_utf16().count();
        if length > 1019 {
            names.push_str(", …");
            break;
        }
        names.push_str(separator);
        names.push_str(&name);
    }
    if names.is_empty() {
        "None".into()
    } else {
        names
    }
}

fn role_names(ctx: &Context, guild: GuildId, roles: &[RoleId]) -> String {
    let cached = ctx.cache.guild(guild);
    role_text(roles.iter().map(|id| {
        cached
            .as_ref()
            .and_then(|guild| guild.roles.get(id))
            .map_or_else(
                || format!("<@&{id}>"),
                |role| {
                    format!(
                        "`{}`",
                        role.name.replace('`', "ʼ").replace(['\r', '\n'], " ")
                    )
                },
            )
    }))
}

fn join_embed(member: &Member, at: Timestamp) -> CreateEmbed {
    let user = &member.user;
    let created = user.id.created_at();
    let age = at.unix_timestamp() - created.unix_timestamp();
    let warning = if age < 7 * DAY { "⚠️ " } else { "" };
    member_embed(user, member.face(), at, GREEN)
        .description(format!("<@{}> **joined the server**", user.id))
        .field(
            "Account age",
            format!(
                "{warning}{} (<t:{}:d>)",
                duration_text(age),
                created.unix_timestamp()
            ),
            false,
        )
}

fn leave_embed(
    user: &User,
    face: String,
    joined: Option<Timestamp>,
    roles: Option<String>,
    at: Timestamp,
) -> CreateEmbed {
    let stay = joined.map_or_else(
        || UNKNOWN.into(),
        |date| duration_text(at.unix_timestamp() - date.unix_timestamp()),
    );
    member_embed(user, face, at, RED)
        .description(format!("<@{}> **left the server**", user.id))
        .field("Time on server", stay, false)
        .field("Roles", roles.unwrap_or_else(|| UNKNOWN.into()), false)
}

pub(in crate::channels::discord) fn on_join(ctx: &Context, member: Member) {
    let Some(channel) = destination(Kind::MemberJoined, None) else {
        return;
    };
    let at = Timestamp::now();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        submit(
            &ctx,
            member.guild_id,
            channel,
            Post::embed(join_embed(&member, at)),
        );
    });
}

pub(in crate::channels::discord) fn on_leave(
    ctx: &Context,
    guild: GuildId,
    user: User,
    member: Option<Member>,
) {
    let Some(channel) = destination(Kind::MemberLeft, None) else {
        return;
    };
    let at = Timestamp::now();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let face = member.as_ref().map_or_else(|| user.face(), Member::face);
        let joined = member.as_ref().and_then(|member| member.joined_at);
        let roles = member
            .as_ref()
            .map(|member| role_names(&ctx, guild, &member.roles));
        submit(
            &ctx,
            guild,
            channel,
            Post::embed(leave_embed(&user, face, joined, roles, at)),
        );
    });
}

/// Discord sends these gateway events when the bot has View Audit Log. Caching
/// the relevant entries avoids a separate REST read per role or nick change.
pub(in crate::channels::discord) fn on_audit(guild: GuildId, entry: AuditLogEntry) {
    if !super::enabled()
        || entry.target_id.is_none()
        || !matches!(
            entry.action,
            Action::Member(
                MemberAction::BanAdd
                    | MemberAction::BanRemove
                    | MemberAction::Update
                    | MemberAction::RoleUpdate
            )
        )
    {
        return;
    }
    let mut recent = AUDIT.lock();
    if recent.len() >= RECENT_AUDIT_LIMIT {
        recent.pop_front();
    }
    recent.push_back((guild, entry));
}

fn audit_entries(guild: GuildId, target: UserId, at: Timestamp) -> Vec<AuditLogEntry> {
    let at = at.unix_timestamp();
    let mut result: Vec<_> = AUDIT
        .lock()
        .iter()
        .rev()
        .filter(|(entry_guild, entry)| {
            *entry_guild == guild
                && entry.target_id.is_some_and(|id| id.get() == target.get())
                && at.abs_diff(entry.id.created_at().unix_timestamp()) <= AUDIT_WINDOW_SECS
        })
        .map(|(_, entry)| entry.clone())
        .collect();
    result.sort_by_key(|entry| at.abs_diff(entry.id.created_at().unix_timestamp()));
    result
}

fn by_line(actor: Option<UserId>) -> String {
    actor.map_or_else(String::new, |id| format!(" by <@{id}>"))
}

fn roles_embed(
    base: CreateEmbed,
    user: UserId,
    roles: &str,
    added: bool,
    actor: Option<UserId>,
) -> CreateEmbed {
    let (action, field) = if added {
        ("was given the roles", "Roles added")
    } else {
        ("was removed from the role(s)", "Roles removed")
    };
    base.description(format!("<@{user}> **{action}** {roles}{}", by_line(actor)))
        .field(field, roles, false)
}

fn before_after(
    base: CreateEmbed,
    user: UserId,
    action: &str,
    before: &str,
    after: &str,
    actor: Option<UserId>,
) -> CreateEmbed {
    base.description(format!("<@{user}> **{action}**{}", by_line(actor)))
        .field("Before", before, false)
        .field("After", after, false)
}

fn avatar_link(url: &str) -> String {
    format!("[View avatar]({url})")
}

fn username_embed(base: CreateEmbed, old: &User, new: &User) -> CreateEmbed {
    before_after(
        base,
        new.id,
        "changed their username",
        &markdown(&old.name),
        &markdown(&new.name),
        None,
    )
}

fn avatar_embed(
    base: CreateEmbed,
    user: UserId,
    action: &str,
    before: &str,
    after: &str,
) -> CreateEmbed {
    before_after(
        base,
        user,
        action,
        &avatar_link(before),
        &avatar_link(after),
        None,
    )
    .thumbnail(after)
}

fn post_profile_changes(
    ctx: &Context,
    guild: GuildId,
    old: &User,
    new: &User,
    at: Timestamp,
    face: &str,
) {
    let base = || member_embed(new, face.into(), at, BLUE);
    if old.name != new.name
        && let Some(channel) = destination(Kind::MemberUsernameChanged, None)
    {
        let embed = username_embed(base(), old, new);
        submit(ctx, guild, channel, Post::embed(embed));
    }
    if old.avatar != new.avatar
        && let Some(channel) = destination(Kind::MemberAvatarChanged, None)
    {
        let embed = avatar_embed(
            base(),
            new.id,
            "changed their avatar",
            &old.face(),
            &new.face(),
        );
        submit(ctx, guild, channel, Post::embed(embed));
    }
}

pub(in crate::channels::discord) fn on_user_update(
    ctx: &Context,
    old: Option<CurrentUser>,
    new: CurrentUser,
) {
    let Some(old) = old else { return };
    if !super::enabled() || (old.name == new.name && old.avatar == new.avatar) {
        return;
    }
    let ctx = ctx.clone();
    let at = Timestamp::now();
    tokio::spawn(async move {
        for guild in ctx.cache.guilds() {
            post_profile_changes(&ctx, guild, &old, &new, at, &new.face());
        }
    });
}

/// Returns the first matching change and its executor. The caller checks its
/// values against the event so unrelated member updates do not supply an actor.
fn audit_change<T>(
    entries: &[AuditLogEntry],
    read: impl Fn(&Change) -> Option<T>,
) -> Option<(T, UserId)> {
    entries.iter().find_map(|entry| {
        let changes = entry.changes.as_ref()?;
        changes
            .iter()
            .find_map(&read)
            .map(|found| (found, entry.user_id))
    })
}

fn changed_roles(before: &[RoleId], after: &[RoleId]) -> Vec<RoleId> {
    after
        .iter()
        .filter(|role| !before.contains(role))
        .copied()
        .collect()
}

fn role_change(
    entries: &[AuditLogEntry],
    old: Option<&Member>,
    new: &[RoleId],
    added: bool,
) -> (Vec<RoleId>, Option<UserId>) {
    let known = old.map(|old| {
        if added {
            changed_roles(&old.roles, new)
        } else {
            changed_roles(new, &old.roles)
        }
    });
    let audited = audit_change(entries, |change| {
        let changes = match change {
            Change::RolesAdded {
                new: Some(roles), ..
            } if added => roles,
            Change::RolesRemove {
                new: Some(roles), ..
            } if !added => roles,
            _ => return None,
        };
        let matches = if let Some(known) = &known {
            known.len() == changes.len() && changes.iter().all(|role| known.contains(&role.id))
        } else {
            changes.iter().all(|role| new.contains(&role.id) == added)
        };
        matches.then(|| changes.iter().map(|role| role.id).collect::<Vec<_>>())
    });
    match audited {
        Some((roles, actor)) => (roles, Some(actor)),
        None => (known.unwrap_or_default(), None),
    }
}

fn nick_change(
    entries: &[AuditLogEntry],
    old: Option<&Member>,
    new: Option<&str>,
) -> Option<(String, Option<UserId>)> {
    if old.is_some_and(|old| old.nick.as_deref() == new) {
        return None;
    }
    let audited = audit_change(entries, |change| match change {
        Change::Nick {
            old: before,
            new: after,
        } if after.as_deref() == new && old.is_none_or(|old| old.nick == *before) => {
            Some(before.as_deref().map(markdown))
        }
        _ => None,
    });
    match old {
        Some(old) => Some((
            old.nick.as_deref().map_or_else(|| "None".into(), markdown),
            audited.map(|(_, actor)| actor),
        )),
        None => {
            audited.map(|(before, actor)| (before.unwrap_or_else(|| UNKNOWN.into()), Some(actor)))
        }
    }
}

fn timeout_change(
    entries: &[AuditLogEntry],
    old: Option<&Member>,
    new: Option<Timestamp>,
) -> Option<(String, Option<UserId>)> {
    if old.is_some_and(|member| member.communication_disabled_until == new) {
        return None;
    }
    let audited = audit_change(entries, |change| match change {
        Change::CommunicationDisabledUntil {
            old: before,
            new: after,
        } if *after == new
            && old.is_none_or(|member| member.communication_disabled_until == *before) =>
        {
            Some(*before)
        }
        _ => None,
    });
    match old {
        Some(old) => Some((
            timeout_value(old.communication_disabled_until),
            audited.map(|(_, actor)| actor),
        )),
        None => audited.map(|(before, actor)| (timeout_value(before), Some(actor))),
    }
}

fn timeout_embed(
    base: CreateEmbed,
    user: UserId,
    before: &str,
    after: Option<Timestamp>,
    actor: Option<UserId>,
) -> CreateEmbed {
    let action = if after.is_some() {
        "was timed out"
    } else {
        "had their timeout removed"
    };
    before_after(base, user, action, before, &timeout_value(after), actor)
}

fn timeout_value(until: Option<Timestamp>) -> String {
    until.map_or_else(
        || "None".into(),
        |stamp| format!("<t:{}:f>", stamp.unix_timestamp()),
    )
}

async fn post_member_changes(
    ctx: &Context,
    old: Option<Member>,
    event: GuildMemberUpdateEvent,
    at: Timestamp,
) {
    let guild = event.guild_id;
    let user = &event.user;
    let face = event.avatar.map_or_else(
        || user.face(),
        |hash| {
            let extension = if hash.is_animated() { "gif" } else { "webp" };
            format!(
                "https://cdn.discordapp.com/guilds/{guild}/users/{}/avatars/{hash}.{extension}",
                user.id
            )
        },
    );
    if let Some(old) = &old {
        // Global updates to our own bot also arrive separately as USER_UPDATE.
        if user.id != ctx.cache.current_user().id {
            post_profile_changes(ctx, guild, &old.user, user, at, &face);
        }
        if old.avatar != event.avatar
            && let Some(channel) = destination(Kind::MemberAvatarChanged, None)
        {
            let base = member_embed(user, face.clone(), at, BLUE);
            let embed = avatar_embed(
                base,
                user.id,
                "changed their server avatar",
                &old.face(),
                &face,
            );
            submit(ctx, guild, channel, Post::embed(embed));
        }
        if old.roles == event.roles
            && old.nick == event.nick
            && old.communication_disabled_until == event.communication_disabled_until
        {
            return;
        }
    }

    let roles_added = destination(Kind::MemberRolesAdded, None);
    let roles_removed = destination(Kind::MemberRolesRemoved, None);
    let nickname = destination(Kind::MemberNicknameChanged, None);
    let timeout_kind = if event.communication_disabled_until.is_some() {
        Kind::MemberTimedOut
    } else {
        Kind::MemberTimeoutRemoved
    };
    let timeout = destination(timeout_kind, None);
    if [roles_added, roles_removed, nickname, timeout]
        .iter()
        .all(Option::is_none)
    {
        return;
    }

    // The update and the matching audit entry can arrive in either order.
    tokio::time::sleep(AUDIT_WAIT).await;
    let entries = audit_entries(guild, user.id, at);
    let base = || member_embed(user, face.clone(), at, BLUE);
    let old = old.as_ref();
    for (channel, added) in [(roles_added, true), (roles_removed, false)] {
        if let Some(channel) = channel {
            let (roles, actor) = role_change(&entries, old, &event.roles, added);
            if !roles.is_empty() {
                let roles = role_names(ctx, guild, &roles);
                submit(
                    ctx,
                    guild,
                    channel,
                    Post::embed(roles_embed(base(), user.id, &roles, added, actor)),
                );
            }
        }
    }
    if let Some(channel) = nickname
        && let Some((before, actor)) = nick_change(&entries, old, event.nick.as_deref())
    {
        let after = event
            .nick
            .as_deref()
            .map_or_else(|| "None".into(), markdown);
        let actor = actor.filter(|id| *id != user.id);
        let embed = before_after(
            base(),
            user.id,
            "changed their nickname",
            &before,
            &after,
            actor,
        );
        submit(ctx, guild, channel, Post::embed(embed));
    }
    if let Some(channel) = timeout
        && let Some((before, actor)) =
            timeout_change(&entries, old, event.communication_disabled_until)
    {
        let embed = timeout_embed(
            base(),
            user.id,
            &before,
            event.communication_disabled_until,
            actor,
        );
        submit(ctx, guild, channel, Post::embed(embed));
    }
}

pub(in crate::channels::discord) fn on_member_update(
    ctx: &Context,
    old: Option<Member>,
    event: GuildMemberUpdateEvent,
) {
    if !super::enabled() {
        return;
    }
    let ctx = ctx.clone();
    let at = Timestamp::now();
    tokio::spawn(async move { post_member_changes(&ctx, old, event, at).await });
}

fn ban_embed(
    user: &User,
    banned: bool,
    audit: Option<&AuditLogEntry>,
    case: Option<&Case>,
    at: Timestamp,
) -> CreateEmbed {
    let (action, colour) = if banned {
        ("was banned", RED)
    } else {
        ("was unbanned", GREEN)
    };
    let actor = case
        .map(|case| UserId::new(case.moderator_id))
        .or_else(|| audit.map(|entry| entry.user_id));
    let mut embed = member_embed(user, user.face(), at, colour).description(format!(
        "<@{}> **{action}**{}",
        user.id,
        by_line(actor)
    ));
    if let Some(case) = case {
        embed = embed.field("Case", format!("Case #{}", case.id), false);
    }
    let reason = case
        .map(|case| case.reason.as_str())
        .or_else(|| audit.and_then(|entry| entry.reason.as_deref()));
    if let Some(reason) = reason.filter(|reason| !reason.is_empty()) {
        embed = embed.field("Reason", truncate(&markdown(reason), 1024), false);
    }
    embed
}

pub(in crate::channels::discord) fn on_ban(
    ctx: &Context,
    guild: GuildId,
    user: User,
    banned: bool,
) {
    let kind = if banned {
        Kind::MemberBanned
    } else {
        Kind::MemberUnbanned
    };
    let Some(channel) = destination(kind, None) else {
        return;
    };
    let ctx = ctx.clone();
    let at = Timestamp::now();
    let happened = Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(AUDIT_WAIT).await;
        let entries = audit_entries(guild, user.id, at);
        let action = if banned {
            MemberAction::BanAdd
        } else {
            MemberAction::BanRemove
        };
        let audit = entries
            .iter()
            .find(|entry| entry.action.num() == Action::Member(action).num());
        let own_id = ctx.cache.current_user().id;
        let case = if audit.is_none_or(|entry| entry.user_id == own_id) {
            let reason = audit.and_then(|entry| entry.reason.as_deref());
            if let Some(mut receipt) =
                modcmd::take_actionlog_ban(guild, user.id, banned, reason, happened)
            {
                // The gateway can arrive while the command is committing the case.
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), receipt.wait_for(Option::is_some))
                        .await;
                receipt.borrow().clone()
            } else {
                None
            }
        } else {
            None
        };
        submit(
            &ctx,
            guild,
            channel,
            Post::embed(ban_embed(&user, banned, audit, case.as_ref(), at)),
        );
    });
}

fn voice_kind(before: Option<ChannelId>, after: Option<ChannelId>) -> Option<Kind> {
    match (before, after) {
        (None, Some(_)) => Some(Kind::VoiceJoined),
        (Some(_), None) => Some(Kind::VoiceLeft),
        (Some(before), Some(after)) if before != after => Some(Kind::VoiceMoved),
        _ => None,
    }
}

fn voice_embed(
    user: UserId,
    profile: Option<(&User, String)>,
    before: Option<ChannelId>,
    after: Option<ChannelId>,
    at: Timestamp,
) -> Option<CreateEmbed> {
    // The room emoji and move arrow distinguish these lines from Dyno voice records.
    let (action, colour) = match (before, after) {
        (None, Some(room)) => (format!("joined voice channel 🔊 <#{room}>"), GREEN),
        (Some(room), None) => (format!("left voice channel 🔊 <#{room}>"), RED),
        (Some(from), Some(to)) if from != to => (
            format!("switched voice channel 🔊 <#{from}> ➜ 🔊 <#{to}>"),
            BLUE,
        ),
        _ => return None,
    };
    let bot = if profile.as_ref().is_some_and(|(user, _)| user.bot) {
        " (bot)"
    } else {
        ""
    };
    let base = if let Some((user, face)) = profile {
        member_embed(user, face, at, colour)
    } else {
        CreateEmbed::new()
            .author(CreateEmbedAuthor::new(user.to_string()))
            .colour(colour)
            .footer(CreateEmbedFooter::new(format!("ID: {user}")))
            .timestamp(at)
    };
    Some(base.description(format!("<@{user}>{bot} {action}")))
}

pub(in crate::channels::discord) fn on_voice(
    ctx: &Context,
    old: Option<VoiceState>,
    new: VoiceState,
) {
    let before = old.as_ref().and_then(|state| state.channel_id);
    let Some(kind) = voice_kind(before, new.channel_id) else {
        return;
    };
    let Some(channel) = destination(kind, None) else {
        return;
    };
    let Some(guild) = new
        .guild_id
        .or_else(|| old.as_ref().and_then(|state| state.guild_id))
    else {
        return;
    };
    let at = Timestamp::now();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let member = new.member.or_else(|| old.and_then(|state| state.member));
        let cached = member
            .is_none()
            .then(|| ctx.cache.user(new.user_id))
            .flatten();
        let profile = member
            .as_ref()
            .map(|member| (&member.user, member.face()))
            .or_else(|| cached.as_ref().map(|user| (&**user, user.face())));
        if let Some(embed) = voice_embed(new.user_id, profile, before, new.channel_id, at) {
            submit(&ctx, guild, channel, Post::embed(embed));
        }
    });
}

fn invite_embed(
    code: &str,
    channel: ChannelId,
    created: bool,
    inviter: Option<&User>,
    at: Timestamp,
) -> CreateEmbed {
    let (title, action, colour) = if created {
        ("Invite Created", "created", GREEN)
    } else {
        ("Invite Deleted", "deleted", RED)
    };
    let by = by_line(inviter.map(|user| user.id));
    let mut embed = CreateEmbed::new()
        .title(title)
        .colour(colour)
        .timestamp(at)
        .description(format!("Invite `{code}` was {action} for <#{channel}>{by}"))
        .footer(CreateEmbedFooter::new(format!("ID: {code}")));
    if let Some(user) = inviter {
        embed = embed.author(CreateEmbedAuthor::new(&user.name).icon_url(user.face()));
    }
    embed
}

pub(in crate::channels::discord) fn on_invite_create(ctx: &Context, event: InviteCreateEvent) {
    let (Some(channel), Some(guild)) = (destination(Kind::InviteCreated, None), event.guild_id)
    else {
        return;
    };
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let embed = invite_embed(
            &event.code,
            event.channel_id,
            true,
            event.inviter.as_ref(),
            event.created_at,
        );
        submit(&ctx, guild, channel, Post::embed(embed));
    });
}

pub(in crate::channels::discord) fn on_invite_delete(ctx: &Context, event: InviteDeleteEvent) {
    let (Some(channel), Some(guild)) = (destination(Kind::InviteDeleted, None), event.guild_id)
    else {
        return;
    };
    let at = Timestamp::now();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let embed = invite_embed(&event.code, event.channel_id, false, None, at);
        submit(&ctx, guild, channel, Post::embed(embed));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::{modcmd_store, stats::parse_voice_line};
    use serde_json::{Value, json};

    const NOW: i64 = 1_796_774_400;

    fn stamp(seconds: i64) -> Timestamp {
        Timestamp::from_unix_timestamp(seconds).unwrap()
    }

    fn profile(age_days: i64) -> User {
        let elapsed_ms = (NOW - age_days * DAY) * 1000 - 1_420_070_400_000;
        let mut user = User::default();
        user.id = UserId::new((elapsed_ms as u64) << 22);
        user.name = "Fresh_Name".into();
        user
    }

    fn member(user: &User) -> Member {
        serde_json::from_value(json!({
            "guild_id": "12",
            "user": user,
            "joined_at": "2026-12-01T00:00:00Z",
            "roles": ["23"],
            "deaf": false,
            "mute": false,
            "flags": 0
        }))
        .unwrap()
    }

    fn wire(embed: CreateEmbed) -> Value {
        serde_json::to_value(embed).unwrap()
    }

    fn assert_field(embed: &Value, index: usize, name: &str, value: &str) {
        let field = &embed["fields"][index];
        assert_eq!(field["name"], name);
        assert_eq!(field["value"], value);
    }

    fn audit(action: u8, changes: Value, reason: Option<&str>) -> AuditLogEntry {
        serde_json::from_value(json!({
            "action_type": action,
            "target_id": "15",
            "user_id": "27",
            "id": "123",
            "reason": reason,
            "changes": changes
        }))
        .unwrap()
    }

    #[test]
    fn join_flags_accounts_younger_than_seven_days() {
        let user = profile(6);
        let embed = wire(join_embed(&member(&user), stamp(NOW)));
        assert_eq!(embed["author"]["name"], user.name);
        assert_eq!(embed["author"]["icon_url"], user.face());
        assert_eq!(embed["color"], GREEN);
        assert_eq!(embed["footer"]["text"], format!("ID: {}", user.id));
        assert!(embed["timestamp"].is_string());
        assert_eq!(embed["fields"][0]["name"], "Account age");
        assert!(
            embed["fields"][0]["value"]
                .as_str()
                .unwrap()
                .starts_with("⚠️ 6 days")
        );

        let old = wire(join_embed(&member(&profile(7)), stamp(NOW)));
        assert!(
            old["fields"][0]["value"]
                .as_str()
                .unwrap()
                .starts_with("7 days")
        );
    }

    #[test]
    fn leave_has_stay_and_roles_or_marks_missing_information() {
        let user = profile(8);
        let known = wire(leave_embed(
            &user,
            user.face(),
            Some(stamp(NOW - 2 * DAY)),
            Some("`mods`".into()),
            stamp(NOW),
        ));
        assert_eq!(known["color"], RED);
        assert_field(&known, 0, "Time on server", "2 days");
        assert_field(&known, 1, "Roles", "`mods`");
        let unknown = wire(leave_embed(&user, user.face(), None, None, stamp(NOW)));
        assert_field(&unknown, 0, "Time on server", UNKNOWN);
        assert_field(&unknown, 1, "Roles", UNKNOWN);
    }

    #[test]
    fn role_audit_must_agree_with_the_event_delta() {
        let user = profile(8);
        let old = member(&user);
        let role = RoleId::new(24);
        let moderator = UserId::new(27);
        let entry = audit(
            25,
            json!([
                {"key":"$add","new_value":[{"id":"24","name":"mods"}]},
                {"key":"$remove","new_value":[{"id":"23","name":"helper"}]}
            ]),
            None,
        );
        let unrelated = audit(
            25,
            json!([
                {"key":"$add","new_value":[{"id":"28","name":"wrong"}]}
            ]),
            None,
        );
        let entries = [unrelated, entry];
        assert_eq!(
            role_change(&entries, Some(&old), &[role], true),
            (vec![role], Some(moderator))
        );
        assert_eq!(
            role_change(&entries, Some(&old), &[role], false),
            (vec![RoleId::new(23)], Some(moderator))
        );
        assert_eq!(role_change(&entries, None, &[], true), (vec![], None));
        let roles = role_text(["`mods`".into(), "`modu`".into()].into_iter());
        for (added, field) in [(true, "Roles added"), (false, "Roles removed")] {
            let base = member_embed(&user, user.face(), stamp(NOW), BLUE);
            let embed = wire(roles_embed(base, user.id, &roles, added, Some(moderator)));
            assert_field(&embed, 0, field, "`mods`, `modu`");
            assert!(
                embed["description"]
                    .as_str()
                    .unwrap()
                    .ends_with(" by <@27>")
            );
        }
        let many = role_text(std::iter::repeat_n("`🦀 rust role`".into(), 300));
        assert!(many.ends_with(", …") && many.encode_utf16().count() <= 1024);
    }

    #[test]
    fn nick_timeout_and_profile_embeds_show_before_and_after() {
        let user = profile(8);
        let mut old = member(&user);
        old.nick = Some("Old_*name".into());
        let next = stamp(NOW + 3600);
        let audit = audit(
            24,
            json!([
                {"key":"nick","old_value":"Old_*name","new_value":"New"},
                {"key":"communication_disabled_until","new_value":next}
            ]),
            None,
        );
        let entries = [audit];
        let (before, actor) = nick_change(&entries, Some(&old), Some("New")).unwrap();
        assert_eq!(actor, Some(UserId::new(27)));
        let base = || member_embed(&user, user.face(), stamp(NOW), BLUE);
        let nick = wire(before_after(
            base(),
            user.id,
            "changed their nickname",
            &before,
            "New",
            actor,
        ));
        assert_field(&nick, 0, "Before", r"Old\_\*name");
        assert_field(&nick, 1, "After", "New");
        assert!(nick["description"].as_str().unwrap().ends_with(" by <@27>"));

        let (before, actor) = timeout_change(&entries, Some(&old), Some(next)).unwrap();
        let timeout = wire(timeout_embed(base(), user.id, &before, Some(next), actor));
        assert_field(&timeout, 0, "Before", "None");
        assert_field(&timeout, 1, "After", &format!("<t:{}:f>", NOW + 3600));
        assert!(
            timeout["description"]
                .as_str()
                .unwrap()
                .contains("**was timed out** by <@27>")
        );

        old.communication_disabled_until = Some(next);
        let (before, actor) = timeout_change(&[], Some(&old), None).unwrap();
        let removed = wire(timeout_embed(base(), user.id, &before, None, actor));
        assert_field(&removed, 0, "Before", &format!("<t:{}:f>", NOW + 3600));
        assert_field(&removed, 1, "After", "None");
        assert!(
            removed["description"]
                .as_str()
                .unwrap()
                .contains("**had their timeout removed**")
        );

        let mut new = user.clone();
        new.name = "new_name".into();
        let username = wire(username_embed(base(), &user, &new));
        assert_field(&username, 0, "Before", r"Fresh\_Name");
        assert_field(&username, 1, "After", r"new\_name");
        let before = "https://cdn.discordapp.com/old.png";
        let after = "https://cdn.discordapp.com/new.png";
        let avatar = wire(avatar_embed(
            base(),
            user.id,
            "changed their avatar",
            before,
            after,
        ));
        assert_field(&avatar, 0, "Before", &avatar_link(before));
        assert_field(&avatar, 1, "After", &avatar_link(after));
        assert_eq!(avatar["thumbnail"]["url"], after);
    }

    #[test]
    fn ban_case_and_reason_come_from_moderation_and_external_bans_work() {
        let user = profile(8);
        let case = Case {
            id: 139,
            guild_id: 12,
            kind: modcmd_store::Kind::Ban,
            target_id: user.id.get(),
            target_name: user.name.clone(),
            moderator_id: 32,
            moderator_name: "Mod".into(),
            reason: "Repeated spam".into(),
            created_at: NOW,
            duration_secs: None,
            expires_at: None,
            active: true,
            deleted: false,
            dm_delivered: None,
            log_message_id: None,
            log_channel_id: None,
            related_case_id: None,
            ban_audit_reason: None,
            target_profile: None,
        };
        let embed = wire(ban_embed(&user, true, None, Some(&case), stamp(NOW)));
        assert_field(&embed, 0, "Case", "Case #139");
        assert_field(&embed, 1, "Reason", "Repeated spam");
        assert!(
            embed["description"]
                .as_str()
                .unwrap()
                .ends_with("**was banned** by <@32>")
        );

        let reason = "🦀".repeat(600);
        let external = audit(23, json!([]), Some(&reason));
        let embed = wire(ban_embed(&user, false, Some(&external), None, stamp(NOW)));
        assert_eq!(embed["fields"][0]["name"], "Reason");
        let text = embed["fields"][0]["value"].as_str().unwrap();
        assert!(text.ends_with('…') && text.encode_utf16().count() <= 1024);
        assert!(
            embed["description"]
                .as_str()
                .unwrap()
                .ends_with("**was unbanned** by <@27>")
        );
        assert_eq!(embed["fields"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn voice_events_are_distinct_from_dyno_and_mark_bots() {
        let mut user = profile(8);
        let room_a = ChannelId::new(12);
        let room_b = ChannelId::new(13);
        for (before, after, action, colour) in [
            (None, Some(room_a), "joined voice channel 🔊 <#12>", GREEN),
            (Some(room_a), None, "left voice channel 🔊 <#12>", RED),
            (
                Some(room_a),
                Some(room_b),
                "switched voice channel 🔊 <#12> ➜ 🔊 <#13>",
                BLUE,
            ),
        ] {
            let embed = wire(
                voice_embed(
                    user.id,
                    Some((&user, user.face())),
                    before,
                    after,
                    stamp(NOW),
                )
                .unwrap(),
            );
            let description = embed["description"].as_str().unwrap();
            assert!(description.ends_with(action));
            assert_eq!(embed["color"], colour);
            assert!(parse_voice_line(description).is_none());
        }
        user.bot = true;
        let bot = wire(
            voice_embed(
                user.id,
                Some((&user, user.face())),
                Some(room_a),
                Some(room_b),
                stamp(NOW),
            )
            .unwrap(),
        );
        assert!(
            bot["description"]
                .as_str()
                .unwrap()
                .contains(" (bot) switched voice channel")
        );
        assert!(voice_embed(user.id, None, Some(room_a), Some(room_a), stamp(NOW)).is_none());
    }

    #[test]
    fn invite_embeds_show_the_code_channel_and_inviter() {
        let user = profile(8);
        let channel = ChannelId::new(12);
        let created = wire(invite_embed("code", channel, true, Some(&user), stamp(NOW)));
        let deleted = wire(invite_embed("code", channel, false, None, stamp(NOW)));
        assert_eq!(created["title"], "Invite Created");
        assert_eq!(created["author"]["name"], user.name);
        assert_eq!(created["footer"]["text"], "ID: code");
        assert!(
            created["description"]
                .as_str()
                .unwrap()
                .contains("created for <#12> by ")
        );
        assert_eq!(deleted["title"], "Invite Deleted");
        assert_eq!(
            deleted["description"],
            "Invite `code` was deleted for <#12>"
        );
    }
}
