mod store;

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::Utc;
use serenity::all::{
    CommandDataOptionValue, CommandInteraction, CommandOptionType, Context, CreateAllowedMentions,
    CreateCommand, CreateCommandOption, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditInteractionResponse, EditMember, GuildId,
    Http, InteractionContext, Message, MessageFlags, MessageReference, MessageType,
};
use serenity::utils::MessageBuilder;
use tokio::sync::Mutex;

use self::store::{Away, MemberKey, Store};
use super::control;

pub const COMMAND: &str = "afk";
const DEFAULT_PREFIX: &str = "[AFK] ";
const MAX_REASON: u16 = 100;
const NICK_LIMIT: usize = 32;
const GRACE_MS: i64 = 5_000;
const AFK_LEAD: &str = "💤 **";
const AFK_SET: &str = "** is now AFK: ";
const AFK_MENTIONED: &str = "** is AFK: ";
const WELCOME_LEAD: &str = "👋 Welcome back **";
const WELCOME_BACK: &str = "**, I removed your AFK.";
static DB: OnceLock<Store> = OnceLock::new();
// Serialize nickname edits and status transitions for the same member without
// holding a database lock across Discord calls.
static MEMBER_LOCKS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];

pub fn open(workspace: &str) -> anyhow::Result<()> {
    let _ = DB.set(Store::open(workspace)?);
    Ok(())
}

fn member_lock(key: MemberKey) -> &'static Mutex<()> {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    &MEMBER_LOCKS[hasher.finish() as usize % MEMBER_LOCKS.len()]
}

pub fn builder() -> CreateCommand {
    CreateCommand::new(COMMAND)
        .description("Mark yourself away until you send another message")
        .contexts(vec![InteractionContext::Guild])
        .add_option(
            CreateCommandOption::new(CommandOptionType::String, "reason", "why you are away")
                .max_length(MAX_REASON),
        )
}

pub async fn on_command(ctx: &Context, command: &CommandInteraction) {
    let (Some(guild), Some(db), true) =
        (command.guild_id, DB.get(), control::on("VIZIER_AFK", true))
    else {
        let _ = command
            .create_response(
                &ctx.http,
                CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content("AFK is unavailable here.")
                        .ephemeral(true),
                ),
            )
            .await;
        return;
    };
    if let Err(err) = command.defer(&ctx.http).await {
        tracing::warn!("afk: could not respond to command: {err}");
        return;
    }
    let reason = command
        .data
        .options
        .iter()
        .find_map(|option| match &option.value {
            CommandDataOptionValue::String(reason) if option.name == "reason" => {
                Some(reason.trim())
            }
            _ => None,
        })
        .filter(|reason| !reason.is_empty())
        .unwrap_or("AFK");
    let content = match set_away(
        &ctx.http,
        db,
        MemberKey(guild, command.user.id),
        command,
        reason,
    )
    .await
    {
        Ok(content) => content,
        Err(err) => {
            tracing::warn!("afk: could not save status: {err}");
            "I couldn't set your AFK status.".into()
        }
    };
    let reply = EditInteractionResponse::new()
        .content(content)
        .flags(MessageFlags::SUPPRESS_EMBEDS)
        .allowed_mentions(CreateAllowedMentions::new());
    if let Err(err) = command.edit_response(&ctx.http, reply).await {
        tracing::warn!("afk: could not post acknowledgement: {err}");
    }
}

async fn set_away(
    http: &Http,
    db: &Store,
    key: MemberKey,
    command: &CommandInteraction,
    reason: &str,
) -> rusqlite::Result<String> {
    let _guard = member_lock(key).lock().await;
    let existing = db.get(key, i64::MAX)?;
    // An interaction can carry the old nickname if it arrived while a previous
    // /afk or return was still editing it. Read Discord after taking the lock.
    let live_member = key.0.member(http, key.1).await.ok();
    let member = live_member.as_ref().or(command.member.as_deref());
    let current_nick = member.and_then(|member| member.nick.as_deref());
    let previous_nick = existing
        .as_ref()
        .map_or(current_nick, |old| restore_nick(old, current_nick));
    let display_name = previous_nick.unwrap_or_else(|| command.user.display_name());
    let prefix = control::var("VIZIER_AFK_PREFIX")
        .map(|prefix| format!("{prefix} "))
        .unwrap_or_else(|| DEFAULT_PREFIX.into());
    let entry = Away {
        reason: reason.chars().take(usize::from(MAX_REASON)).collect(),
        since_ms: Utc::now().timestamp_millis(),
        name: display_name
            .strip_prefix(&prefix)
            .filter(|name| !name.is_empty())
            .unwrap_or(display_name)
            .into(),
        previous_nick: previous_nick.map(str::to_owned),
        afk_nick: member.map(|_| afk_nickname(display_name, &prefix)),
        prefix,
    };
    db.set(key, &entry)?;
    let nickname_ok = match entry.afk_nick.as_deref() {
        Some(nick) if Some(nick) == current_nick => true,
        Some(nick) => key
            .0
            .edit_member(http, key.1, EditMember::new().nickname(nick))
            .await
            .is_ok(),
        None => false,
    };
    let mut reply = MessageBuilder::new();
    reply
        .push(AFK_LEAD)
        .push_safe(entry.name)
        .push(AFK_SET)
        .push_safe(entry.reason);
    if !nickname_ok {
        reply.push(" (I couldn't change your nickname.)");
    }
    Ok(reply.build())
}

fn afk_nickname(name: &str, prefix: &str) -> String {
    let name = name.strip_prefix(prefix).unwrap_or(name);
    prefix
        .chars()
        .chain(name.chars())
        .take(NICK_LIMIT)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn restore_nick<'a>(entry: &'a Away, current: Option<&'a str>) -> Option<&'a str> {
    let previous = entry.previous_nick.as_deref();
    if current == entry.afk_nick.as_deref() || current == previous {
        return previous;
    }
    current
        .map(|nick| nick.strip_prefix(&entry.prefix).unwrap_or(nick))
        .filter(|nick| !nick.is_empty())
}

fn duration_text(elapsed_ms: i64) -> String {
    let secs = elapsed_ms.max(0) / 1000;
    if secs < 60 {
        return format!("{secs}s");
    }
    [
        (secs / 86400, 'd'),
        (secs / 3600 % 24, 'h'),
        (secs / 60 % 60, 'm'),
    ]
    .into_iter()
    .filter(|(value, _)| *value > 0)
    .take(2)
    .map(|(value, unit)| format!("{value}{unit}"))
    .collect::<Vec<_>>()
    .join(" ")
}

pub fn on_message(ctx: &Context, guild: GuildId, msg: &Message) {
    let Some(db) = DB.get() else { return };
    if !control::on("VIZIER_AFK", true)
        || !matches!(msg.kind, MessageType::Regular | MessageType::InlineReply)
    {
        return;
    }
    let author = MemberKey(guild, msg.author.id);
    let posted_ms = msg.timestamp.timestamp_millis();
    let due_by = posted_ms - GRACE_MS;
    let returning = match db.get(author, due_by) {
        Ok(entry) => entry.is_some(),
        Err(err) => {
            tracing::warn!("afk: could not read member status: {err}");
            false
        }
    };
    if !returning && msg.mentions.is_empty() && msg.kind != MessageType::InlineReply {
        return;
    }
    let http = ctx.http.clone();
    let msg = msg.clone();
    tokio::spawn(async move {
        if returning {
            match clear_away(&http, db, author, &msg, due_by).await {
                Ok(Some(welcome)) => post_temporary(&http, &msg, welcome, 10).await,
                Ok(None) => (),
                Err(err) => tracing::warn!("afk: could not clear member status: {err}"),
            }
        }
        let mut mentioned: HashSet<_> = msg
            .mentions
            .iter()
            .filter(|user| !user.bot)
            .map(|user| user.id)
            .collect();
        if msg.kind == MessageType::InlineReply {
            if let Some(parent) = &msg.referenced_message {
                mentioned.insert(parent.author.id);
            } else if let Some(reference) = &msg.message_reference
                && let Some(id) = reference.message_id
                && db.guild_has_away_members(guild).unwrap_or(false)
                && let Ok(parent) = reference.channel_id.message(&http, id).await
            {
                mentioned.insert(parent.author.id);
            }
        }
        mentioned.remove(&msg.author.id);
        for id in mentioned {
            match db.mention(
                MemberKey(guild, id),
                msg.channel_id,
                posted_ms,
                Utc::now().timestamp_millis(),
            ) {
                Ok(Some((name, reason, since_ms))) => {
                    let content = MessageBuilder::new()
                        .push(AFK_LEAD)
                        .push_safe(name)
                        .push(AFK_MENTIONED)
                        .push_safe(reason)
                        .push(format!(" — <t:{}:R>", since_ms / 1000))
                        .build();
                    post_temporary(&http, &msg, content, 15).await;
                }
                Ok(None) => (),
                Err(err) => tracing::warn!("afk: could not record mention: {err}"),
            }
        }
    });
}

async fn clear_away(
    http: &Http,
    db: &Store,
    key: MemberKey,
    msg: &Message,
    due_by: i64,
) -> rusqlite::Result<Option<String>> {
    let _guard = member_lock(key).lock().await;
    let Some(entry) = db.get(key, due_by)? else {
        return Ok(None);
    };
    // Compare with the live nickname so a change made while away is preserved.
    let live_member = key.0.member(http, key.1).await.ok();
    let current_nick = live_member
        .as_ref()
        .map(|member| member.nick.as_deref())
        .or_else(|| msg.member.as_ref().map(|member| member.nick.as_deref()));
    let mut name = msg.author.display_name();
    if let Some(current_nick) = current_nick {
        let restored = restore_nick(&entry, current_nick);
        name = restored.unwrap_or(name);
        if restored != current_nick {
            if let Err(err) = key
                .0
                .edit_member(
                    http,
                    key.1,
                    EditMember::new().nickname(restored.unwrap_or_default()),
                )
                .await
            {
                tracing::warn!("afk: could not restore nickname for {}: {err}", key.1);
            }
        }
    }
    let mentions = db.clear(key)?;
    let duration = duration_text(msg.timestamp.timestamp_millis() - entry.since_ms);
    let mut reply = MessageBuilder::new();
    reply
        .push(WELCOME_LEAD)
        .push_safe(name)
        .push(WELCOME_BACK)
        .push(format!(" You were away for {duration}."));
    match mentions {
        0 => (),
        1 => {
            reply.push(" You were mentioned 1 time.");
        }
        _ => {
            reply.push(format!(" You were mentioned {mentions} times."));
        }
    }
    Ok(Some(reply.build()))
}

pub fn is_notice(msg: &Message, bot_user_id: u64) -> bool {
    msg.author.id.get() == bot_user_id
        && (msg
            .content
            .strip_prefix(AFK_LEAD)
            .is_some_and(|body| body.contains(AFK_SET) || body.contains(AFK_MENTIONED))
            || msg
                .content
                .strip_prefix(WELCOME_LEAD)
                .is_some_and(|body| body.contains(WELCOME_BACK)))
}

async fn post_temporary(http: &Arc<Http>, msg: &Message, content: String, seconds: u64) {
    let reply = CreateMessage::new()
        .content(content)
        .flags(MessageFlags::SUPPRESS_EMBEDS)
        .reference_message(MessageReference::from(msg).fail_if_not_exists(false))
        .allowed_mentions(CreateAllowedMentions::new().replied_user(false));
    match msg.channel_id.send_message(http, reply).await {
        Ok(sent) => {
            let (channel, id) = (sent.channel_id, sent.id);
            let http = http.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                let _ = channel.delete_message(&http, id).await;
            });
        }
        Err(err) => tracing::warn!("afk: could not send reply: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serenity::all::UserId;

    fn entry(previous_nick: Option<&str>) -> Away {
        Away {
            reason: "AFK".into(),
            since_ms: 10_000,
            name: "Member".into(),
            prefix: DEFAULT_PREFIX.into(),
            previous_nick: previous_nick.map(str::to_owned),
            afk_nick: Some("[AFK] Member".into()),
        }
    }

    #[test]
    fn nickname_gets_the_prefix_once_and_fits_the_character_limit() {
        assert_eq!(afk_nickname("Member", DEFAULT_PREFIX), "[AFK] Member");
        assert_eq!(afk_nickname("[AFK] Member", DEFAULT_PREFIX), "[AFK] Member");
        assert_eq!(
            afk_nickname(&"é".repeat(50), DEFAULT_PREFIX),
            format!("[AFK] {}", "é".repeat(26))
        );
        assert_eq!(afk_nickname("Member", "Away: "), "Away: Member");
    }

    #[test]
    fn restoral_keeps_the_previous_nickname_or_new_edit() {
        let had_nick = entry(Some("Member"));
        assert_eq!(
            restore_nick(&had_nick, Some("[AFK] Member")),
            Some("Member")
        );
        assert_eq!(restore_nick(&entry(None), Some("[AFK] Member")), None);
        assert_eq!(restore_nick(&had_nick, Some("New")), Some("New"));
        assert_eq!(restore_nick(&had_nick, Some("[AFK] New")), Some("New"));
        assert_eq!(restore_nick(&had_nick, None), None);
        assert_eq!(
            restore_nick(&entry(Some("[AFK] Member")), Some("[AFK] Member")),
            Some("[AFK] Member")
        );
    }

    #[test]
    fn duration_uses_compact_units() {
        assert_eq!(duration_text(15_500), "15s");
        assert_eq!(duration_text(240_000), "4m");
        assert_eq!(duration_text(7_983_000), "2h 13m");
        assert_eq!(duration_text(97_560_000), "1d 3h");
    }

    #[test]
    fn messages_only_clear_afk_after_the_grace_period() {
        let workspace = tempfile::tempdir().unwrap();
        let db = Store::open(workspace.path().to_str().unwrap()).unwrap();
        let key = MemberKey(GuildId::new(1), UserId::new(2));
        let entry = entry(None);
        db.set(key, &entry).unwrap();
        let boundary = entry.since_ms + GRACE_MS;
        assert!(db.get(key, boundary - 1 - GRACE_MS).unwrap().is_none());
        assert!(db.get(key, boundary - GRACE_MS).unwrap().is_some());
    }
}
