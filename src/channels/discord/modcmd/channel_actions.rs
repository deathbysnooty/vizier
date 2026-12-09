//! Message and channel changes for the human-run `/mod` commands.

use std::collections::HashSet;

use serde::Deserialize;
use serenity::all::{
    ChannelId, ChannelType, CommandDataOption, CommandDataOptionValue, CommandInteraction, Context,
    EditChannel, EditThread, GetMessages, GuildChannel, Message, MessageId, PermissionOverwrite,
    PermissionOverwriteType, Permissions, RoleId, TargetId, Timestamp, UserId,
};
use serenity::http::{LightMethod, Request, Route};

use super::{
    DAY, Moderator, audit_reason, db, discord_error, discord_status, duration_words, integer,
    option, permission, permission_name, string, user_option,
};
use crate::channels::discord::control;

const MAX_PURGE_COUNT: usize = 1_000;
const MESSAGE_PAGE: usize = 100;
const BULK_DELETE_AGE_SECS: i64 = 14 * DAY;
const LOCK_BITS: u64 =
    Permissions::SEND_MESSAGES.bits() | Permissions::SEND_MESSAGES_IN_THREADS.bits();
type Overwrite = Option<(u64, u64)>;

pub(super) async fn run(
    ctx: &Context,
    command: &CommandInteraction,
    subcommand: &str,
    options: &[CommandDataOption],
) -> Result<String, String> {
    let guild_id = command
        .guild_id
        .ok_or_else(|| "Use this command in the server.".to_string())?;
    let required = permission(subcommand)
        .ok_or_else(|| "That moderation command is unavailable.".to_string())?;
    let moderator = Moderator::load(ctx, guild_id, command.user.id)
        .await
        .map_err(|error| error.to_string())?;
    let channel_id = match option(options, "channel") {
        Some(CommandDataOptionValue::Channel(channel)) => *channel,
        _ => command.channel_id,
    };
    let name = moderator.name();
    match subcommand {
        "purge" => {
            let count = purge_count(integer(options, "count").unwrap_or_default())?;
            let contains = string(options, "contains");
            if contains.is_some_and(str::is_empty) {
                return Err("Enter some text for the contains filter.".into());
            }
            let filters = PurgeFilters {
                user: user_option(options),
                contains,
                bots_only: matches!(
                    option(options, "bots_only"),
                    Some(CommandDataOptionValue::Boolean(true))
                ),
            };
            checked_channel(ctx, &moderator, command.channel_id, channel_id, required).await?;
            purge(
                ctx,
                channel_id,
                count,
                filters,
                &audit_reason(name, "Purge messages"),
            )
            .await
        }
        "lock" | "unlock" => {
            let lock = subcommand == "lock";
            let reason = string(options, "reason").unwrap_or(if lock {
                "Lock channel"
            } else {
                "Unlock channel"
            });
            let channel =
                checked_channel(ctx, &moderator, command.channel_id, channel_id, required).await?;
            let changed = set_lock(ctx, &channel, lock, &audit_reason(name, reason)).await?;
            Ok(match (lock, changed) {
                (true, true) => format!("Locked <#{channel_id}>."),
                (true, false) => format!("<#{channel_id}> is already locked for @everyone."),
                (false, true) => format!("Restored the previous permissions for <#{channel_id}>."),
                (false, false) => format!("Loduchand has no saved lock for <#{channel_id}>."),
            })
        }
        "lockdown" => {
            let lock = match string(options, "state") {
                Some("on") => true,
                Some("off") => false,
                _ => return Err("Choose whether to turn lockdown on or off.".into()),
            };
            lockdown(
                ctx,
                &moderator,
                command.channel_id,
                lock,
                &audit_reason(name, if lock { "Lockdown on" } else { "Lockdown off" }),
            )
            .await
        }
        "slowmode" => {
            let seconds = integer(options, "seconds")
                .filter(|secs| (0..=21_600).contains(secs))
                .ok_or_else(|| "Choose a slowmode between 0 and 21,600 seconds.".to_string())?
                as u16;
            let channel =
                checked_channel(ctx, &moderator, command.channel_id, channel_id, required).await?;
            slowmode(
                ctx,
                &channel,
                seconds,
                &audit_reason(name, "Change slowmode"),
            )
            .await
        }
        _ => Err("That moderation command is unavailable.".into()),
    }
}

pub(super) fn is_thread(kind: ChannelType) -> bool {
    matches!(
        kind,
        ChannelType::NewsThread | ChannelType::PublicThread | ChannelType::PrivateThread
    )
}

/// Serenity's default overwrite deserializer drops permission bits it doesn't
/// know yet. Read the bit strings intact so unlocking can restore them too.
#[derive(Deserialize)]
struct ChannelResponse {
    #[serde(flatten)]
    channel: GuildChannel,
    #[serde(default, rename = "permission_overwrites")]
    overwrites: Vec<RawOverwrite>,
}

#[derive(Deserialize)]
struct RawOverwrite {
    id: TargetId,
    #[serde(rename = "type")]
    kind: u8,
    allow: String,
    deny: String,
}

impl ChannelResponse {
    fn into_channel(mut self) -> Result<GuildChannel, String> {
        let invalid =
            || "Discord returned permissions I couldn't read for that channel.".to_string();
        for overwrite in self.overwrites {
            let kind = match overwrite.kind {
                0 => PermissionOverwriteType::Role(RoleId::new(overwrite.id.get())),
                1 => PermissionOverwriteType::Member(UserId::new(overwrite.id.get())),
                _ => return Err(invalid()),
            };
            self.channel
                .permission_overwrites
                .push(PermissionOverwrite {
                    kind,
                    allow: Permissions::from_bits_retain(
                        overwrite.allow.parse().map_err(|_| invalid())?,
                    ),
                    deny: Permissions::from_bits_retain(
                        overwrite.deny.parse().map_err(|_| invalid())?,
                    ),
                });
        }
        Ok(self.channel)
    }
}

async fn guild_channel(
    ctx: &Context,
    moderator: &Moderator,
    channel_id: ChannelId,
) -> Result<GuildChannel, String> {
    let response: ChannelResponse = ctx
        .http
        .fire(Request::new(
            Route::Channel { channel_id },
            LightMethod::Get,
        ))
        .await
        .map_err(discord_error)?;
    if response.channel.guild_id != moderator.guild.id {
        return Err("Choose a channel in this server.".into());
    }
    response.into_channel()
}

/// Use the moderator's own roles and the selected channel's live overwrites.
async fn checked_channel(
    ctx: &Context,
    moderator: &Moderator,
    invocation_channel: ChannelId,
    channel_id: ChannelId,
    required: Permissions,
) -> Result<GuildChannel, String> {
    let channel = guild_channel(ctx, moderator, channel_id).await?;
    let parent = if is_thread(channel.kind) {
        let parent_id = channel
            .parent_id
            .ok_or_else(|| "I couldn't find this thread's channel.".to_string())?;
        Some(guild_channel(ctx, moderator, parent_id).await?)
    } else {
        None
    };
    let member = &moderator.member;
    let perms = moderator
        .guild
        .user_permissions_in(parent.as_ref().unwrap_or(&channel), member);
    if !perms.view_channel() {
        return Err("You need to be able to see that channel.".into());
    }
    if !perms.contains(required)
        || member
            .communication_disabled_until
            .is_some_and(|until| until > Timestamp::now())
    {
        return Err(format!(
            "You need {} in that channel.",
            permission_name(required)
        ));
    }
    if channel.kind == ChannelType::PrivateThread
        && channel_id != invocation_channel
        && !perms.manage_threads()
    {
        channel_id
            .get_thread_member(&ctx.http, member.user.id, false)
            .await
            .map_err(|_| "You need access to that private thread.".to_string())?;
    }
    Ok(channel)
}

fn purge_count(count: i64) -> Result<usize, String> {
    if (1..=MAX_PURGE_COUNT as i64).contains(&count) {
        Ok(count as usize)
    } else {
        Err("Choose a message count between 1 and 1,000.".into())
    }
}

struct PurgeFilters<'a> {
    user: Option<UserId>,
    contains: Option<&'a str>,
    bots_only: bool,
}

impl PurgeFilters<'_> {
    fn matches(&self, message: &Message) -> bool {
        self.user.is_none_or(|user| message.author.id == user)
            && self
                .contains
                .is_none_or(|text| message.content.contains(text))
            && (!self.bots_only || message.author.bot)
    }
}

fn recent(id: MessageId) -> bool {
    id.created_at().unix_timestamp() > Timestamp::now().unix_timestamp() - BULK_DELETE_AGE_SECS
}

async fn purge(
    ctx: &Context,
    channel: ChannelId,
    count: usize,
    filters: PurgeFilters<'_>,
    reason: &str,
) -> Result<String, String> {
    let mut ids = Vec::with_capacity(count);
    let mut before = None;
    // The count caps deletions. A filter may need to read several pages to fill it.
    loop {
        let mut query = GetMessages::new().limit(MESSAGE_PAGE as u8);
        if let Some(id) = before {
            query = query.before(id);
        }
        let page = channel
            .messages(&ctx.http, query)
            .await
            .map_err(discord_error)?;
        before = page.iter().map(|message| message.id).min();
        ids.extend(
            page.iter()
                .filter(|message| recent(message.id) && filters.matches(message))
                .take(count - ids.len())
                .map(|message| message.id),
        );
        if ids.len() == count || page.len() < MESSAGE_PAGE || before.is_some_and(|id| !recent(id)) {
            break;
        }
    }

    let mut deleted = 0;
    for batch in ids.chunks(MESSAGE_PAGE) {
        let mut eligible: Vec<_> = batch.iter().copied().filter(|id| recent(*id)).collect();
        let mut result = delete_batch(ctx, channel, &eligible, reason).await;
        if result
            .as_ref()
            .is_err_and(|error| discord_code(error, 50034))
        {
            // A message may cross the age cutoff between checking it and Discord deleting it.
            eligible.retain(|id| recent(*id));
            result = delete_batch(ctx, channel, &eligible, reason).await;
        }
        match result {
            Ok(()) => deleted += eligible.len(),
            Err(error) if eligible.len() == 1 && discord_code(&error, 10008) => {}
            Err(error) => {
                return Err(format!(
                    "{} {}",
                    purge_reply(deleted, channel),
                    discord_error(*error)
                ));
            }
        }
    }
    Ok(purge_reply(deleted, channel))
}

fn discord_code(error: &serenity::Error, code: isize) -> bool {
    discord_status(error).is_some_and(|(_, received)| received == code)
}

async fn delete_batch(
    ctx: &Context,
    channel: ChannelId,
    ids: &[MessageId],
    reason: &str,
) -> Result<(), Box<serenity::Error>> {
    match ids {
        [] => Ok(()),
        [id] => ctx.http.delete_message(channel, *id, Some(reason)).await,
        _ => {
            ctx.http
                .delete_messages(
                    channel,
                    &serde_json::json!({ "messages": ids }),
                    Some(reason),
                )
                .await
        }
    }
    .map_err(Box::new)
}

fn purge_reply(deleted: usize, channel: ChannelId) -> String {
    let noun = if deleted == 1 { "message" } else { "messages" };
    format!("Deleted {deleted} {noun} in <#{channel}>.")
}

fn next_overwrite(current: Overwrite, original: Option<Overwrite>, lock: bool) -> Overwrite {
    if lock {
        let (allow, deny) = current.unwrap_or_default();
        Some((allow & !LOCK_BITS, deny | LOCK_BITS))
    } else {
        original.unwrap_or(current)
    }
}

fn store_error(error: rusqlite::Error) -> String {
    tracing::warn!("mod: channel lock store: {error}");
    "I couldn't save or restore the channel permissions.".into()
}

async fn set_lock(
    ctx: &Context,
    channel: &GuildChannel,
    lock: bool,
    reason: &str,
) -> Result<bool, String> {
    if is_thread(channel.kind) {
        return Err(
            "Threads use their parent channel's permissions. Choose the parent channel to lock or unlock it.".into(),
        );
    }
    let guild_id = channel.guild_id.get();
    let channel_id = channel.id.get();
    let db = db().map_err(|error| error.to_string())?;
    let original = db
        .lock()
        .lock_snapshot(guild_id, channel_id)
        .map_err(store_error)?;
    let everyone = channel.guild_id.everyone_role();
    let current = channel
        .permission_overwrites
        .iter()
        .find(|overwrite| overwrite.kind == PermissionOverwriteType::Role(everyone))
        .map(|overwrite| (overwrite.allow.bits(), overwrite.deny.bits()));
    let next = next_overwrite(current, original, lock);

    if next != current {
        // Save before the request so an interrupted lock can still be undone.
        if lock && original.is_none() {
            db.lock()
                .save_lock_snapshot(guild_id, channel_id, current)
                .map_err(store_error)?;
        }
        let target = TargetId::new(everyone.get());
        match next {
            Some((allow, deny)) => {
                let overwrite = PermissionOverwrite {
                    kind: PermissionOverwriteType::Role(everyone),
                    allow: Permissions::from_bits_retain(allow),
                    deny: Permissions::from_bits_retain(deny),
                };
                ctx.http
                    .create_permission(channel.id, target, &overwrite, Some(reason))
                    .await
                    .map_err(discord_error)?;
            }
            None => ctx
                .http
                .delete_permission(channel.id, target, Some(reason))
                .await
                .map_err(discord_error)?,
        }
    }
    let restored = !lock && original.is_some();
    if restored {
        db.lock()
            .remove_lock_snapshot(guild_id, channel_id)
            .map_err(store_error)?;
    }
    Ok(next != current || restored)
}

async fn lockdown(
    ctx: &Context,
    moderator: &Moderator,
    invocation_channel: ChannelId,
    lock: bool,
    reason: &str,
) -> Result<String, String> {
    let mut seen = HashSet::new();
    let channels: Vec<_> = control::ids("VIZIER_MOD_LOCKDOWN_CHANNELS")
        .into_iter()
        .filter(|id| *id != 0 && seen.insert(*id))
        .map(ChannelId::new)
        .collect();
    if channels.is_empty() {
        return Err("Set the lockdown channels on the panel first.".into());
    }

    let mut changed = 0;
    let mut unchanged = 0;
    let mut failures = Vec::new();
    for id in channels {
        let result = match checked_channel(
            ctx,
            moderator,
            invocation_channel,
            id,
            Permissions::MANAGE_CHANNELS,
        )
        .await
        {
            Ok(channel) => set_lock(ctx, &channel, lock, reason).await,
            Err(error) => Err(error),
        };
        match result {
            Ok(true) => changed += 1,
            Ok(false) => unchanged += 1,
            Err(error) => failures.push(format!("<#{id}> · {error}")),
        }
    }
    let change = if lock {
        "Locked"
    } else {
        "Restored permissions in"
    };
    let noun = if changed == 1 { "channel" } else { "channels" };
    let mut reply = format!("{change} {changed} {noun}. {unchanged} unchanged.");
    if !failures.is_empty() {
        reply.push_str(&format!(" {} failed.", failures.len()));
        for error in failures.iter().take(5) {
            reply.push('\n');
            reply.push_str(error);
        }
    }
    Ok(reply)
}

async fn slowmode(
    ctx: &Context,
    channel: &GuildChannel,
    seconds: u16,
    reason: &str,
) -> Result<String, String> {
    if is_thread(channel.kind) {
        channel
            .id
            .edit_thread(
                &ctx.http,
                EditThread::new()
                    .rate_limit_per_user(seconds)
                    .audit_log_reason(reason),
            )
            .await
            .map_err(discord_error)?;
    } else {
        channel
            .id
            .edit(
                &ctx.http,
                EditChannel::new()
                    .rate_limit_per_user(seconds)
                    .audit_log_reason(reason),
            )
            .await
            .map_err(discord_error)?;
    }
    let id = channel.id;
    if seconds == 0 {
        Ok(format!("Slowmode is off in <#{id}>."))
    } else {
        Ok(format!(
            "Slowmode in <#{id}> is now {}.",
            duration_words(seconds.into())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modcmd_purge_accepts_only_one_to_a_thousand() {
        assert_eq!(purge_count(1), Ok(1));
        assert_eq!(purge_count(1_000), Ok(1_000));
        for count in [-1, 0, 1_001, i64::MAX] {
            assert!(purge_count(count).is_err());
        }
    }

    #[test]
    fn modcmd_lock_only_denies_sending_and_unlock_restores_exactly() {
        let original = Some((
            (Permissions::SEND_MESSAGES | Permissions::ADD_REACTIONS).bits(),
            Permissions::ATTACH_FILES.bits(),
        ));
        let locked = next_overwrite(original, None, true);
        assert_eq!(
            locked,
            Some((
                Permissions::ADD_REACTIONS.bits(),
                (Permissions::ATTACH_FILES
                    | Permissions::SEND_MESSAGES
                    | Permissions::SEND_MESSAGES_IN_THREADS)
                    .bits(),
            ))
        );
        assert_eq!(next_overwrite(locked, Some(original), true), locked);
        assert_eq!(next_overwrite(locked, Some(original), false), original);
        assert_eq!(next_overwrite(locked, None, false), locked);
    }

    #[test]
    fn modcmd_unlock_distinguishes_a_missing_overwrite_from_an_empty_overwrite() {
        for original in [None, Some((0, 0))] {
            let locked = next_overwrite(original, None, true);
            assert_eq!(locked, Some((0, LOCK_BITS)));
            assert_eq!(next_overwrite(locked, Some(original), false), original);
        }
    }

    #[test]
    fn modcmd_lock_keeps_permission_bits_newer_than_serenity() {
        let future_bit = 1_u64 << 63;
        let response: ChannelResponse = serde_json::from_value(serde_json::json!({
            "id": "9", "guild_id": "7", "type": 0, "name": "general",
            "permission_overwrites": [{"id": "7", "type": 0, "allow": future_bit.to_string(), "deny": "0"}],
        }))
        .unwrap();
        let channel = response.into_channel().unwrap();
        assert_eq!(channel.permission_overwrites.len(), 1);
        let overwrite = &channel.permission_overwrites[0];
        assert_eq!(
            overwrite.kind,
            PermissionOverwriteType::Role(channel.guild_id.everyone_role())
        );
        let original = Some((overwrite.allow.bits(), overwrite.deny.bits()));
        assert_eq!(original, Some((future_bit, 0)));
        let locked = next_overwrite(original, None, true);
        assert_eq!(locked, Some((future_bit, LOCK_BITS)));
        assert_eq!(next_overwrite(locked, Some(original), false), original);
    }
}
