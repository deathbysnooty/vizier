//! Human-run moderation commands, numbered case notices, and temporary ban expiry.

mod channel_actions;
mod notices;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use serenity::all::{
    Channel, ChannelId, CommandDataOption, CommandDataOptionValue, CommandInteraction,
    CommandOptionType, ComponentInteraction, Context, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateCommand, CreateCommandOption, CreateEmbed, CreateEmbedFooter,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage,
    EditInteractionResponse, EditMember, Error as DiscordError, GuildId, InteractionContext,
    Member, ModalInteraction, PartialGuild, Permissions, Timestamp, UserId,
};
use serenity::http::{HttpError, LightMethod, Request, Route};
use tokio::sync::{Mutex, watch};

use super::control;
use super::modcmd_store::{self as store, Case, Filter, Kind, NewCase, Store, TargetProfile};
use notices::{post_command_log, post_log, public_notice, update_log};

const PREFIX: &str = "modcmd:";
const OFF: &str = "Moderation commands are switched off on the panel.";
const DAY: i64 = 86_400;
const TIMEOUT_MAX: i64 = 28 * DAY;
const LATEST_EXPIRY: i64 = 253_402_300_799;
const REASON_MAX: u16 = 400;
const PAGE_SIZE: u32 = 5;
const PERMISSIONS_ERROR: &str =
    "Discord refused the action. Check Loduchand’s permissions and role.";
static MUTATIONS: Mutex<()> = Mutex::const_new(());
static STARTED: AtomicBool = AtomicBool::new(false);

const BAN_RECEIPT_LIFETIME: Duration = Duration::from_secs(30);
const BAN_RECEIPT_LIMIT: usize = 128;

struct BanReceipt {
    guild: GuildId,
    user: UserId,
    banned: bool,
    started: Instant,
    audit_reason: String,
    case: watch::Receiver<Option<Case>>,
}

static BAN_RECEIPTS: parking_lot::Mutex<VecDeque<BanReceipt>> =
    parking_lot::Mutex::new(VecDeque::new());

fn expect_actionlog_ban(
    guild: GuildId,
    user: UserId,
    banned: bool,
    audit: &str,
) -> Option<watch::Sender<Option<Case>>> {
    use super::actionlog::{Kind as LogKind, destination};
    let kind = if banned {
        LogKind::MemberBanned
    } else {
        LogKind::MemberUnbanned
    };
    destination(kind, None)?;
    let (sender, case) = watch::channel(None);
    let mut receipts = BAN_RECEIPTS.lock();
    let started = Instant::now();
    receipts.retain(|receipt| started.duration_since(receipt.started) <= BAN_RECEIPT_LIFETIME);
    if receipts.len() >= BAN_RECEIPT_LIMIT {
        receipts.pop_front();
    }
    receipts.push_back(BanReceipt {
        guild,
        user,
        banned,
        started,
        audit_reason: audit.into(),
        case,
    });
    Some(sender)
}

/// The gateway can deliver a ban before its case has been written. The action
/// log can wait for this receipt outside the event handler, even without audit
/// log access. Audit reasons further disambiguate entries when available.
pub(super) fn take_actionlog_ban(
    guild: GuildId,
    user: UserId,
    banned: bool,
    audit_reason: Option<&str>,
    happened: Instant,
) -> Option<watch::Receiver<Option<Case>>> {
    let mut receipts = BAN_RECEIPTS.lock();
    let index = receipts.iter().rposition(|receipt| {
        receipt.guild == guild
            && receipt.user == user
            && receipt.banned == banned
            && happened >= receipt.started
            && happened.duration_since(receipt.started) <= BAN_RECEIPT_LIFETIME
            && audit_reason.is_none_or(|reason| reason == receipt.audit_reason)
    })?;
    receipts.remove(index).map(|receipt| receipt.case)
}

#[derive(Debug)]
pub(super) enum ModError {
    Invalid(String),
    NotFound,
    Conflict(String),
    Unavailable(String),
    Discord(String),
    Store,
}

impl std::fmt::Display for ModError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::Invalid(message)
            | Self::Conflict(message)
            | Self::Unavailable(message)
            | Self::Discord(message) => message,
            Self::NotFound => "That case does not exist in this server.",
            Self::Store => "The moderation case store could not finish that request.",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ModError {}

impl From<rusqlite::Error> for ModError {
    fn from(error: rusqlite::Error) -> Self {
        tracing::error!(%error, "mod cases: database request failed");
        Self::Store
    }
}

type ModResult<T> = Result<T, ModError>;

fn db() -> ModResult<&'static parking_lot::Mutex<Store>> {
    store::db()
        .ok_or_else(|| ModError::Unavailable("The moderation case store is unavailable.".into()))
}

fn case_start() -> i64 {
    control::var("VIZIER_MOD_CASE_START")
        .and_then(|value| value.parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(store::DEFAULT_CASE_START)
}

fn option<'a>(options: &'a [CommandDataOption], name: &str) -> Option<&'a CommandDataOptionValue> {
    options
        .iter()
        .find(|option| option.name == name)
        .map(|option| &option.value)
}

fn string<'a>(options: &'a [CommandDataOption], name: &str) -> Option<&'a str> {
    match option(options, name)? {
        CommandDataOptionValue::String(text) => Some(text),
        _ => None,
    }
}

fn integer(options: &[CommandDataOption], name: &str) -> Option<i64> {
    match option(options, name)? {
        CommandDataOptionValue::Integer(number) => Some(*number),
        _ => None,
    }
}

fn user_option(options: &[CommandDataOption]) -> Option<UserId> {
    match option(options, "user")? {
        CommandDataOptionValue::User(user) => Some(*user),
        _ => None,
    }
}

fn user_arg(name: &str, options: &[CommandDataOption]) -> ModResult<UserId> {
    let selected = user_option(options);
    let pasted = (name == "unban")
        .then(|| string(options, "user_id"))
        .flatten();
    match (selected, pasted) {
        (Some(id), None) => Ok(id),
        (None, Some(value)) => {
            let value = value.trim();
            let value = value
                .strip_prefix("<@")
                .and_then(|tag| tag.strip_suffix('>'))
                .unwrap_or(value);
            let id = value
                .trim_start_matches('!')
                .parse::<u64>()
                .ok()
                .filter(|id| *id != 0);
            id.map(UserId::new)
                .ok_or_else(|| ModError::Invalid("Enter a valid Discord user ID.".into()))
        }
        (Some(_), Some(_)) => Err(ModError::Invalid(
            "Choose a user or enter a user ID.".into(),
        )),
        (None, None) => Err(ModError::Invalid("Choose a user.".into())),
    }
}

fn case_id(options: &[CommandDataOption]) -> ModResult<i64> {
    integer(options, "number")
        .filter(|number| *number > 0)
        .ok_or_else(|| ModError::Invalid("Enter a positive case number.".into()))
}

fn reason(text: &str, required: bool) -> ModResult<&str> {
    let text = text.trim();
    if required && text.is_empty() {
        return Err(ModError::Invalid("Enter a reason.".into()));
    }
    if text.chars().count() > usize::from(REASON_MAX) {
        return Err(ModError::Invalid(format!(
            "Keep the reason to {REASON_MAX} characters."
        )));
    }
    Ok(text)
}

fn parse_duration(text: &str) -> Option<i64> {
    let text = text.to_ascii_lowercase();
    let mut remaining = text.trim();
    let mut seconds = 0_i64;
    while !remaining.is_empty() {
        let number_len = remaining.bytes().take_while(u8::is_ascii_digit).count();
        let amount: i64 = remaining[..number_len].parse().ok()?;
        remaining = remaining[number_len..].trim_start();
        let unit_len = remaining
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        let multiplier = match &remaining[..unit_len] {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => DAY,
            "w" | "wk" | "wks" | "week" | "weeks" => 7 * DAY,
            _ => return None,
        };
        seconds = seconds.checked_add(amount.checked_mul(multiplier)?)?;
        remaining = remaining[unit_len..].trim_start();
    }
    (seconds > 0).then_some(seconds)
}

fn duration(text: &str, timeout: bool) -> ModResult<i64> {
    let seconds = parse_duration(text)
        .ok_or_else(|| ModError::Invalid("Enter a duration like 10m, 2 hours or 1h30m.".into()))?;
    if timeout && seconds > TIMEOUT_MAX {
        return Err(ModError::Invalid(
            "Discord timeouts can last up to 28 days.".into(),
        ));
    }
    Ok(seconds)
}

fn expiry(start: i64, seconds: i64) -> ModResult<i64> {
    start
        .checked_add(seconds)
        .filter(|end| *end <= LATEST_EXPIRY)
        .ok_or_else(|| ModError::Invalid("That duration ends too far in the future.".into()))
}

pub(super) fn duration_words(mut seconds: i64) -> String {
    let mut parts = Vec::new();
    for (unit, length) in [
        ("week", 7 * DAY),
        ("day", DAY),
        ("hour", 3600),
        ("minute", 60),
        ("second", 1),
    ] {
        let count = seconds / length;
        if count > 0 {
            let suffix = if count == 1 { "" } else { "s" };
            parts.push(format!("{count} {unit}{suffix}"));
            seconds %= length;
        }
    }
    if parts.is_empty() {
        "0 seconds".into()
    } else {
        parts.join(" ")
    }
}

pub fn builders() -> Vec<CreateCommand> {
    use CommandOptionType::{Boolean, Channel, Integer, String, User};

    let user = || CreateCommandOption::new(User, "user", "The member").required(true);
    let channel = || CreateCommandOption::new(Channel, "channel", "Default is this channel");
    let reason = |required| {
        CreateCommandOption::new(String, "reason", "Why you are taking this action")
            .required(required)
            .max_length(REASON_MAX)
    };
    let duration = |required| {
        CreateCommandOption::new(String, "duration", "Use a length like 10m, 2h or 1 day")
            .required(required)
            .max_length(60)
    };
    let number = || {
        CreateCommandOption::new(Integer, "number", "The case number")
            .required(true)
            .min_int_value(1)
    };
    let command = |name: &str, description: &str, options: Vec<CreateCommandOption>| {
        options.into_iter().fold(
            CreateCommand::new(name)
                .description(description)
                .default_member_permissions(permission(name).unwrap_or_else(Permissions::empty))
                .contexts(vec![InteractionContext::Guild]),
            CreateCommand::add_option,
        )
    };
    let delete_messages = CreateCommandOption::new(
        Integer,
        "delete_messages",
        "How much recent message history to delete",
    )
    .add_int_choice("None", 0)
    .add_int_choice("1 hour", 3600)
    .add_int_choice("1 day", DAY as i32)
    .add_int_choice("7 days", (7 * DAY) as i32);
    vec![
        command("warn", "Warn a member", vec![user(), reason(true)]),
        command("warnings", "Show a member’s active warnings", vec![user()]),
        command("unwarn", "Remove a warning by case number", vec![number()]),
        command(
            "timeout",
            "Time out a member",
            vec![user(), duration(true), reason(false)],
        ),
        command(
            "untimeout",
            "Lift a member’s timeout",
            vec![user(), reason(false)],
        ),
        command("kick", "Kick a member", vec![user(), reason(false)]),
        command(
            "ban",
            "Ban a user permanently, temporarily or as a softban",
            vec![
                user(),
                reason(false),
                duration(false),
                delete_messages,
                CreateCommandOption::new(
                    Boolean,
                    "softban",
                    "Remove the ban immediately after deleting messages",
                ),
            ],
        ),
        command(
            "unban",
            "Unban a user. Pick a user or enter their ID",
            vec![
                CreateCommandOption::new(User, "user", "The user to unban"),
                CreateCommandOption::new(
                    String,
                    "user_id",
                    "Discord user ID, if they are not in the picker",
                )
                .max_length(24),
                reason(false),
            ],
        ),
        command(
            "purge",
            "Delete recent messages",
            vec![
                CreateCommandOption::new(Integer, "count", "How many messages to delete")
                    .required(true)
                    .min_int_value(1)
                    .max_int_value(1000),
                CreateCommandOption::new(User, "user", "Only delete this user’s messages"),
                CreateCommandOption::new(
                    String,
                    "contains",
                    "Only delete messages containing this text",
                )
                .max_length(200),
                CreateCommandOption::new(Boolean, "bots_only", "Only delete messages from bots"),
            ],
        ),
        command(
            "lock",
            "Stop everyone from sending messages in a channel",
            vec![channel(), reason(false)],
        ),
        command(
            "unlock",
            "Restore the channel’s permissions from before the lock",
            vec![channel()],
        ),
        command(
            "slowmode",
            "Set the delay between messages. Use zero to turn it off",
            vec![
                CreateCommandOption::new(Integer, "seconds", "Seconds between messages")
                    .required(true)
                    .min_int_value(0)
                    .max_int_value(21600),
                channel(),
            ],
        ),
        command("case", "Show one moderation case", vec![number()]),
        command(
            "reason",
            "Edit a case’s reason",
            vec![number(), reason(true)],
        ),
        command(
            "modlogs",
            "Show a member’s moderation history",
            vec![user()],
        ),
    ]
}

pub fn owns_command(name: &str) -> bool {
    permission(name).is_some()
}

fn permission(name: &str) -> Option<Permissions> {
    Some(match name {
        "warn" | "unwarn" | "warnings" | "timeout" | "untimeout" | "case" | "reason"
        | "modlogs" => Permissions::MODERATE_MEMBERS,
        "kick" => Permissions::KICK_MEMBERS,
        "ban" | "unban" => Permissions::BAN_MEMBERS,
        "purge" => Permissions::MANAGE_MESSAGES,
        "lock" | "unlock" | "slowmode" => Permissions::MANAGE_CHANNELS,
        _ => return None,
    })
}

fn permission_name(permission: Permissions) -> &'static str {
    match permission {
        Permissions::MODERATE_MEMBERS => "Moderate Members",
        Permissions::KICK_MEMBERS => "Kick Members",
        Permissions::BAN_MEMBERS => "Ban Members",
        Permissions::MANAGE_MESSAGES => "Manage Messages",
        _ => "Manage Channels",
    }
}

fn discord_status(error: &DiscordError) -> Option<(u16, isize)> {
    let DiscordError::Http(HttpError::UnsuccessfulRequest(response)) = error else {
        return None;
    };
    Some((response.status_code.as_u16(), response.error.code))
}

fn discord_error(error: DiscordError) -> String {
    tracing::warn!(%error, "mod: Discord request failed");
    match discord_status(&error) {
        Some((403, _)) => PERMISSIONS_ERROR.into(),
        Some((404, 10007)) => "That member is no longer in this server.".into(),
        Some((404, 10026)) => "That user is already unbanned.".into(),
        _ => "Discord could not finish the action. Try again in a moment.".into(),
    }
}

fn failed(error: DiscordError) -> ModError {
    ModError::Discord(discord_error(error))
}

fn audit_reason(name: &str, reason: &str) -> String {
    let reason = if reason.is_empty() {
        "No reason given"
    } else {
        reason
    };
    let mut available = 512;
    format!("{name}: {reason}")
        .chars()
        .take_while(|character| {
            let size = if character.is_ascii_alphanumeric() {
                1
            } else {
                character.len_utf8() * 3
            };
            if size > available {
                return false;
            }
            available -= size;
            true
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum HierarchyRefusal {
    Owner,
    InvokerRole,
    BotRole,
}

fn hierarchy(
    invoker_position: u16,
    target_position: u16,
    bot_position: u16,
    invoker_is_owner: bool,
    target_is_owner: bool,
) -> Result<(), HierarchyRefusal> {
    if target_is_owner {
        return Err(HierarchyRefusal::Owner);
    }
    if !invoker_is_owner && target_position >= invoker_position {
        return Err(HierarchyRefusal::InvokerRole);
    }
    if target_position >= bot_position {
        return Err(HierarchyRefusal::BotRole);
    }
    Ok(())
}

struct Moderator {
    guild: PartialGuild,
    member: Member,
}

impl Moderator {
    async fn load(ctx: &Context, guild_id: GuildId, user: UserId) -> ModResult<Self> {
        let (guild, member) = tokio::try_join!(
            guild_id.to_partial_guild(&ctx.http),
            guild_id.member(&ctx.http, user),
        )
        .map_err(failed)?;
        Ok(Self { guild, member })
    }

    async fn check(
        ctx: &Context,
        guild_id: GuildId,
        user: UserId,
        channel: Option<ChannelId>,
        required: Permissions,
    ) -> ModResult<Self> {
        let moderator = Self::load(ctx, guild_id, user).await?;
        let Self { guild, member } = &moderator;
        let permissions = if let Some(channel) = channel {
            let Channel::Guild(mut channel) =
                channel.to_channel(&ctx.http).await.map_err(failed)?
            else {
                return Err(ModError::Invalid(
                    "Use this command in a server channel.".into(),
                ));
            };
            if channel_actions::is_thread(channel.kind) {
                let parent = channel.parent_id.ok_or_else(|| {
                    ModError::Invalid("That thread has no parent channel.".into())
                })?;
                let Channel::Guild(parent) = parent.to_channel(&ctx.http).await.map_err(failed)?
                else {
                    return Err(ModError::Invalid(
                        "That thread has no server channel.".into(),
                    ));
                };
                channel = parent;
            }
            if channel.guild_id != guild_id {
                return Err(ModError::Invalid("Choose a channel in this server.".into()));
            }
            guild.user_permissions_in(&channel, member)
        } else {
            guild.member_permissions(member)
        };
        if !permissions.intersects(required | Permissions::ADMINISTRATOR)
            || member
                .communication_disabled_until
                .is_some_and(|until| until > Timestamp::now())
        {
            return Err(ModError::Invalid(format!(
                "You need {} to do that.",
                permission_name(required)
            )));
        }
        Ok(moderator)
    }

    fn id(&self) -> u64 {
        self.member.user.id.get()
    }

    fn name(&self) -> &str {
        self.member.display_name()
    }

    fn position(&self, member: &Member) -> u16 {
        member
            .roles
            .iter()
            .filter_map(|id| self.guild.roles.get(id))
            .map(|role| role.position)
            .max()
            .unwrap_or(0)
    }

    async fn target(&self, ctx: &Context, id: UserId, member_required: bool) -> ModResult<Target> {
        let bot_id = ctx.cache.current_user().id;
        if id == self.member.user.id {
            return Err(ModError::Invalid(
                "Choose someone other than yourself.".into(),
            ));
        }
        if id == bot_id {
            return Err(ModError::Invalid("You can’t moderate Loduchand.".into()));
        }
        if id == self.guild.owner_id {
            return Err(ModError::Invalid(
                "You can’t moderate the server owner.".into(),
            ));
        }
        let member = match self.guild.id.member(&ctx.http, id).await {
            Ok(member) => Some(member),
            Err(error) if discord_status(&error) == Some((404, 10007)) && !member_required => None,
            Err(error) => return Err(failed(error)),
        };
        let (user, name) = match &member {
            Some(member) => (member.user.clone(), member.display_name().to_owned()),
            None => {
                let user = id.to_user(&ctx.http).await.map_err(failed)?;
                let name = user
                    .global_name
                    .clone()
                    .unwrap_or_else(|| user.name.clone());
                (user, name)
            }
        };
        if user.bot {
            return Err(ModError::Invalid("You can’t moderate another bot.".into()));
        }
        if let Some(member) = &member {
            let bot = self
                .guild
                .id
                .member(&ctx.http, bot_id)
                .await
                .map_err(failed)?;
            hierarchy(
                self.position(&self.member),
                self.position(member),
                self.position(&bot),
                self.member.user.id == self.guild.owner_id,
                false,
            )
            .map_err(|refusal| {
                ModError::Invalid(
                    match refusal {
                        HierarchyRefusal::Owner => "You can’t moderate the server owner.",
                        HierarchyRefusal::InvokerRole => {
                            "Your highest role needs to be above theirs."
                        }
                        HierarchyRefusal::BotRole => "Loduchand’s role needs to be above theirs.",
                    }
                    .into(),
                )
            })?;
        }
        let administrator = member
            .as_ref()
            .is_some_and(|member| self.guild.member_permissions(member).administrator());
        let profile = TargetProfile {
            username: user.name.clone(),
            avatar: member.as_ref().map_or_else(|| user.face(), Member::face),
        };
        let timeout_until = member
            .and_then(|member| member.communication_disabled_until)
            .map(|end| end.unix_timestamp());
        Ok(Target {
            id,
            name,
            profile,
            administrator,
            timeout_until,
        })
    }
}

struct Target {
    id: UserId,
    name: String,
    profile: TargetProfile,
    administrator: bool,
    timeout_until: Option<i64>,
}

fn clean_name(name: &str) -> String {
    name.replace(['\n', '\r'], " ").replace(
        ['*', '_', '`', '~', '|', '\\', '>', '<', '[', ']'],
        "\u{200b}",
    )
}

fn quiet_mentions() -> CreateAllowedMentions {
    CreateAllowedMentions::new()
        .empty_users()
        .empty_roles()
        .everyone(false)
        .replied_user(false)
}

fn ephemeral(message: impl Into<String>) -> CreateInteractionResponse {
    CreateInteractionResponse::Message(
        CreateInteractionResponseMessage::new()
            .content(message)
            .ephemeral(true)
            .allowed_mentions(quiet_mentions()),
    )
}

fn reply(message: impl Into<String>) -> EditInteractionResponse {
    EditInteractionResponse::new()
        .content(message)
        .allowed_mentions(quiet_mentions())
}

fn case_for(guild: u64, id: i64) -> ModResult<Case> {
    db()?
        .lock()
        .get(id)?
        .filter(|case| case.guild_id == guild)
        .ok_or(ModError::NotFound)
}

fn draft(guild: u64, kind: Kind, target: (u64, &str), by: (u64, &str), reason: &str) -> NewCase {
    NewCase {
        guild_id: guild,
        kind,
        target_id: target.0,
        target_name: target.1.into(),
        moderator_id: by.0,
        moderator_name: by.1.into(),
        reason: reason.into(),
        created_at: Utc::now().timestamp(),
        duration_secs: None,
        dm_delivered: None,
        related_case_id: None,
        ban_audit_reason: None,
        target_profile: None,
    }
}

fn followup(case: &Case, kind: Kind, by: (u64, &str), reason: &str) -> NewCase {
    let mut result = draft(
        case.guild_id,
        kind,
        (case.target_id, &case.target_name),
        by,
        reason,
    );
    result.related_case_id = Some(case.id);
    result.target_profile.clone_from(&case.target_profile);
    result
}

fn case_embed(case: &Case) -> CreateEmbed {
    let reason = if case.reason.is_empty() {
        format!("No reason given — use /reason number: {}", case.id)
    } else {
        case.reason.clone()
    };
    let dm = match case.dm_delivered {
        Some(true) => "Yes",
        Some(false) => "No (DM failed)",
        None => "No (not sent)",
    };
    let mut embed = CreateEmbed::new()
        .title(format!("Case #{} · {}", case.id, case.kind.label()))
        .field(
            "Member",
            format!("<@{}> (`{}`)", case.target_id, case.target_id),
            false,
        )
        .field(
            "Moderator",
            format!(
                "{} (`{}`)",
                clean_name(&case.moderator_name),
                case.moderator_id
            ),
            false,
        )
        .field("Reason", reason, false)
        .field("DM delivered", dm, true)
        .field("When", format!("<t:{}:f>", case.created_at), true)
        .colour(0x8e9de8);
    if let (Some(length), Some(end)) = (case.duration_secs, case.expires_at) {
        embed = embed.field(
            "Duration",
            format!("{} · <t:{end}:f>", duration_words(length)),
            false,
        );
    } else if case.kind == Kind::Ban {
        embed = embed.field("Duration", "Permanent", false);
    }
    if case.deleted {
        embed = embed.field("Status", "Removed warning", false);
    }
    if let Some(related) = case.related_case_id {
        embed = embed.field("Related case", format!("#{related}"), false);
    }
    embed
}

fn action_phrase(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Warn => Some("warned"),
        Kind::Timeout => Some("timed out"),
        Kind::Kick => Some("kicked"),
        Kind::Ban | Kind::Softban => Some("banned"),
        _ => None,
    }
}

async fn send_dm(ctx: &Context, draft: &NewCase) -> Option<bool> {
    let phrase = action_phrase(draft.kind)?;
    if !control::on("VIZIER_MOD_DM", true) {
        return None;
    }
    let reason = if draft.reason.is_empty() {
        "No reason given."
    } else {
        &draft.reason
    };
    let mut text = format!("You were **{phrase}** in **MLCI**: {reason}");
    if let Some(length) = draft.duration_secs {
        text.push_str(&format!("\nDuration: {}.", duration_words(length)));
    } else if draft.kind == Kind::Softban {
        text.push_str("\nThe ban is lifted immediately.");
    }
    if matches!(draft.kind, Kind::Ban | Kind::Kick | Kind::Softban)
        && let Some(appeal) = control::var("VIZIER_MOD_APPEAL")
    {
        text.push('\n');
        text.extend(
            appeal
                .chars()
                .take(2000_usize.saturating_sub(text.chars().count())),
        );
    }
    let result = UserId::new(draft.target_id)
        .direct_message(
            &ctx.http,
            CreateMessage::new()
                .content(text)
                .allowed_mentions(quiet_mentions()),
        )
        .await;
    if let Err(error) = &result {
        tracing::debug!(target = draft.target_id, %error, "mod: member DM failed");
    }
    Some(result.is_ok())
}

async fn timeout_discord(
    ctx: &Context,
    guild: GuildId,
    target: UserId,
    until: Option<i64>,
    reason: &str,
) -> ModResult<()> {
    let edit = EditMember::new().audit_log_reason(reason);
    let edit = if let Some(until) = until {
        let stamp = Timestamp::from_unix_timestamp(until).map_err(|_| {
            ModError::Invalid("Discord could not use that timeout end time.".into())
        })?;
        edit.disable_communication_until_datetime(stamp)
    } else {
        edit.enable_communication()
    };
    guild
        .edit_member(&ctx.http, target, edit)
        .await
        .map_err(failed)?;
    Ok(())
}

async fn ban_discord(
    ctx: &Context,
    guild_id: GuildId,
    user_id: UserId,
    seconds: u32,
    audit: &str,
) -> Result<(), Box<DiscordError>> {
    if seconds != 3600 {
        return ctx
            .http
            .ban_user(guild_id, user_id, (seconds / DAY as u32) as u8, Some(audit))
            .await
            .map_err(Box::new);
    }
    // Serenity's ban helper accepts whole days. Use its HTTP client for the
    // same Discord route when the moderator chooses one hour.
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut encoded = String::new();
    for byte in audit.bytes() {
        if byte.is_ascii_alphanumeric() {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
    }
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "x-audit-log-reason",
        encoded
            .parse()
            .map_err(HttpError::InvalidHeader)
            .map_err(DiscordError::from)?,
    );
    let request = Request::new(Route::GuildBan { guild_id, user_id }, LightMethod::Put)
        .headers(Some(headers))
        .params(Some(vec![("delete_message_seconds", seconds.to_string())]));
    ctx.http.request(request).await?;
    Ok(())
}

async fn member_action(ctx: &Context, draft: &mut NewCase, delete_seconds: u32) -> ModResult<Case> {
    let guild = GuildId::new(draft.guild_id);
    let user = UserId::new(draft.target_id);
    let audit = audit_reason(&draft.moderator_name, &draft.reason);
    if matches!(draft.kind, Kind::Ban | Kind::Softban | Kind::Unban) {
        recover_pending_ban(ctx, draft.guild_id, draft.target_id).await?;
    }
    let was_banned = if matches!(draft.kind, Kind::Ban | Kind::Softban) {
        guild
            .get_ban(&ctx.http, user)
            .await
            .map_err(failed)?
            .is_some()
    } else {
        false
    };
    if was_banned && (draft.duration_secs.is_some() || draft.kind == Kind::Softban) {
        return Err(ModError::Conflict(
            "That user is already banned. To change a temporary ban, open its case in the panel."
                .into(),
        ));
    }

    // Check the requested expiry before sending a DM, then start the clock
    // when the Discord action is issued.
    if let Some(seconds) = draft.duration_secs {
        expiry(draft.created_at, seconds)?;
    }
    draft.dm_delivered = send_dm(ctx, draft).await;
    draft.created_at = Utc::now().timestamp();
    let until = draft
        .duration_secs
        .map(|seconds| expiry(draft.created_at, seconds))
        .transpose()?;

    let mut ban_receipt = None;
    let mut unban_receipt = None;
    match draft.kind {
        Kind::Warn => {}
        Kind::Timeout => timeout_discord(ctx, guild, user, until, &audit).await?,
        Kind::Untimeout => timeout_discord(ctx, guild, user, None, &audit).await?,
        Kind::Kick => guild
            .kick_with_reason(&ctx.http, user, &audit)
            .await
            .map_err(failed)?,
        Kind::Ban | Kind::Softban => {
            draft.ban_audit_reason = Some(audit.clone());
            db()?.lock().stage_ban(draft)?;
            if !was_banned {
                ban_receipt = expect_actionlog_ban(guild, user, true, &audit);
            }
            if let Err(error) = ban_discord(ctx, guild, user, delete_seconds, &audit).await {
                if discord_status(&error)
                    .is_some_and(|(status, _)| matches!(status, 400 | 401 | 403 | 404))
                {
                    db()?
                        .lock()
                        .clear_pending_ban(draft.guild_id, draft.target_id)?;
                }
                return Err(failed(*error));
            }
            if draft.kind == Kind::Softban {
                db()?
                    .lock()
                    .mark_ban_applied(draft.guild_id, draft.target_id)?;
                unban_receipt = expect_actionlog_ban(guild, user, false, &audit);
                if let Err(error) = remove_ban(ctx, guild, user, &audit).await {
                    tracing::warn!(%error, %user, "mod: softban needs an unban retry");
                    return Err(ModError::Discord(
                        "The ban went through. Loduchand will retry the unban.".into(),
                    ));
                }
            } else if was_banned {
                // Discord can retain the old reason when the user was already banned.
                draft.ban_audit_reason = guild
                    .get_ban(&ctx.http, user)
                    .await
                    .map_err(failed)?
                    .and_then(|ban| ban.reason);
            }
        }
        Kind::Unban => {
            unban_receipt = expect_actionlog_ban(guild, user, false, &audit);
            ctx.http
                .remove_ban(guild, user, Some(&audit))
                .await
                .map_err(failed)?;
        }
        _ => {
            return Err(ModError::Invalid(
                "That action is not available here.".into(),
            ));
        }
    }
    let case = if matches!(draft.kind, Kind::Ban | Kind::Softban) {
        db()?.lock().record_pending_ban(draft, case_start())?
    } else {
        db()?.lock().record(draft, case_start())?
    };
    for receipt in [ban_receipt, unban_receipt].into_iter().flatten() {
        receipt.send_replace(Some(case.clone()));
    }
    post_log(ctx, &case).await;
    Ok(case)
}

fn delete_seconds(kind: Kind, options: &[CommandDataOption]) -> ModResult<u32> {
    let default = if kind == Kind::Softban { DAY } else { 0 };
    let seconds = integer(options, "delete_messages").unwrap_or(default);
    match seconds {
        0 | 3600 | DAY | 604_800 => Ok(seconds as u32),
        _ => Err(ModError::Invalid(
            "Choose one of the message deletion options.".into(),
        )),
    }
}

fn member_action_options(
    name: &str,
    options: &[CommandDataOption],
) -> ModResult<(Kind, Option<i64>, u32)> {
    let softban = name == "ban"
        && matches!(
            option(options, "softban"),
            Some(CommandDataOptionValue::Boolean(true))
        );
    let kind = if softban {
        Kind::Softban
    } else {
        Kind::from_key(name)
            .ok_or_else(|| ModError::Invalid("Choose a moderation action.".into()))?
    };
    let length = string(options, "duration").unwrap_or_default().trim();
    let length = match kind {
        Kind::Timeout => Some(duration(length, true)?),
        Kind::Ban if !length.is_empty() => Some(duration(length, false)?),
        Kind::Softban if !length.is_empty() => {
            return Err(ModError::Invalid(
                "Leave duration empty for a softban.".into(),
            ));
        }
        _ => None,
    };
    Ok((kind, length, delete_seconds(kind, options)?))
}

async fn run_member(
    ctx: &Context,
    moderator: &Moderator,
    name: &str,
    options: &[CommandDataOption],
) -> ModResult<Case> {
    let (kind, length, delete_seconds) = member_action_options(name, options)?;
    let guild = moderator.guild.id.get();
    let target = moderator
        .target(
            ctx,
            user_arg(name, options)?,
            !matches!(kind, Kind::Ban | Kind::Unban),
        )
        .await?;
    if kind == Kind::Timeout && target.administrator {
        return Err(ModError::Invalid(
            "Discord won’t time out someone with Administrator permission.".into(),
        ));
    }
    let reason = reason(
        string(options, "reason").unwrap_or_default(),
        kind == Kind::Warn,
    )?;
    let mut draft = draft(
        guild,
        kind,
        (target.id.get(), &target.name),
        (moderator.id(), moderator.name()),
        reason,
    );
    draft.duration_secs = length;
    draft.target_profile = Some(target.profile);
    let prior = match kind {
        Kind::Untimeout => Some(Kind::Timeout),
        Kind::Unban => Some(Kind::Ban),
        _ => None,
    };
    if let Some(prior) = prior {
        draft.related_case_id = db()?
            .lock()
            .active_case(guild, target.id.get(), prior)?
            .map(|case| case.id);
    }
    member_action(ctx, &mut draft, delete_seconds).await
}

async fn edit_reason(
    ctx: Option<&Context>,
    case: &Case,
    reason: &str,
    panel_actor: Option<(u64, &str)>,
) -> ModResult<Case> {
    let reason = self::reason(reason, true)?;
    let mut updated = case.clone();
    reason.clone_into(&mut updated.reason);
    update_log(ctx, &updated).await?;
    let saved = {
        let store = db()?;
        if let Some(actor) = panel_actor {
            let draft = followup(case, Kind::Reason, actor, reason);
            store
                .lock()
                .edit_reason_record(case.id, reason, &draft, case_start())
                .map(|records| records.map(|(_, action)| action))
        } else {
            store.lock().edit_reason(case.id, reason)
        }
    };
    match saved {
        Ok(Some(saved)) => {
            if let (Some(ctx), Some(_)) = (ctx, panel_actor) {
                post_log(ctx, &saved).await;
            }
            Ok(saved)
        }
        other => {
            if let Err(error) = update_log(ctx, case).await {
                tracing::error!(case = case.id, %error, "mod: could not restore the original log reason");
            }
            other?.ok_or(ModError::NotFound)
        }
    }
}

async fn unwarn(ctx: Option<&Context>, case: &Case, by: (u64, &str)) -> ModResult<Case> {
    let draft = followup(case, Kind::Unwarn, by, "Warning removed");
    let action = db()?
        .lock()
        .unwarn(case.id, &draft, case_start())?
        .ok_or_else(|| ModError::Conflict("That case is not an active warning.".into()))?;
    if let Some(ctx) = ctx {
        post_log(ctx, &action).await;
    }
    Ok(action)
}

async fn change_duration(
    ctx: &Context,
    case: &Case,
    value: &str,
    moderator: &Moderator,
    target: &Target,
) -> ModResult<Case> {
    let now = Utc::now().timestamp();
    if !case.active
        || case.expires_at.is_none()
        || !matches!(case.kind, Kind::Ban | Kind::Timeout)
        || (case.kind == Kind::Timeout && case.expires_at.is_some_and(|end| end <= now))
    {
        return Err(ModError::Conflict(
            "Choose an active timeout or temporary ban case.".into(),
        ));
    }
    let seconds = duration(value, case.kind == Kind::Timeout)?;
    let ends = expiry(case.created_at, seconds)?;
    if case.kind == Kind::Ban {
        recover_pending_ban(ctx, case.guild_id, case.target_id).await?;
        if !case_for(case.guild_id, case.id)?.active {
            return Err(ModError::Conflict("That ban is no longer active.".into()));
        }
    }
    check_live_sanction(ctx, case, target).await?;
    if case.kind == Kind::Timeout {
        let audit = audit_reason(
            moderator.name(),
            &format!("Changed the duration of case #{}", case.id),
        );
        timeout_discord(
            ctx,
            moderator.guild.id,
            UserId::new(case.target_id),
            (ends > now).then_some(ends),
            &audit,
        )
        .await?;
    }
    let updated = db()?
        .lock()
        .change_duration(case.id, seconds, now)?
        .ok_or(ModError::NotFound)?;
    if let Err(error) = update_log(Some(ctx), &updated).await {
        tracing::warn!(case = case.id, %error, "mod: could not update the case log duration");
    }
    Ok(updated)
}

fn warning_threshold(
    guild: u64,
    target: u64,
    now: i64,
    window: u64,
    threshold: u64,
) -> ModResult<bool> {
    let since = now.saturating_sub(
        i64::try_from(window)
            .unwrap_or(i64::MAX)
            .saturating_mul(DAY),
    );
    let count = db()?.lock().active_warn_count(guild, target, since, now)?;
    Ok(u64::try_from(count).ok() == Some(threshold))
}

async fn escalate(ctx: &Context, warning: &Case, channel: ChannelId) -> ModResult<()> {
    if !control::on("VIZIER_MOD_ESCALATE", false) {
        return Ok(());
    }
    let threshold = control::number("VIZIER_MOD_ESCALATE_WARNS", 3).max(1);
    let window = control::number("VIZIER_MOD_ESCALATE_WINDOW_DAYS", 30).max(1);
    if !warning_threshold(
        warning.guild_id,
        warning.target_id,
        warning.created_at,
        window,
        threshold,
    )? {
        return Ok(());
    }
    let length = control::var("VIZIER_MOD_ESCALATE_TIMEOUT").unwrap_or_else(|| "1h".into());
    let length = duration(&length, true)?;
    let (bot_id, bot_name) = bot(ctx);
    let moderator =
        Moderator::load(ctx, GuildId::new(warning.guild_id), UserId::new(bot_id)).await?;
    let target = moderator
        .target(ctx, UserId::new(warning.target_id), true)
        .await?;
    if target.administrator {
        return Ok(());
    }
    let mut draft = followup(
        warning,
        Kind::Timeout,
        (bot_id, &bot_name),
        &format!("auto: {threshold} warnings"),
    );
    draft.duration_secs = Some(length);
    let case = member_action(ctx, &mut draft, 0).await?;
    public_notice(ctx, channel, &case).await;
    Ok(())
}

fn bot(ctx: &Context) -> (u64, String) {
    let bot = ctx.cache.current_user();
    (bot.id.get(), bot.name.clone())
}

pub(super) async fn panel_edit_reason(
    ctx: Option<&Context>,
    guild: u64,
    id: i64,
    by: u64,
    by_name: &str,
    reason: &str,
) -> ModResult<Case> {
    let _mutation = MUTATIONS.lock().await;
    let case = case_for(guild, id)?;
    if let Some(ctx) = ctx {
        panel_target(ctx, &case, by, Permissions::MODERATE_MEMBERS).await?;
    }
    let name = format!("panel: {by_name}");
    edit_reason(ctx, &case, reason, Some((by, &name))).await
}

pub(super) async fn panel_unwarn(
    ctx: Option<&Context>,
    guild: u64,
    id: i64,
    by: u64,
    by_name: &str,
) -> ModResult<Case> {
    let _mutation = MUTATIONS.lock().await;
    let case = case_for(guild, id)?;
    if let Some(ctx) = ctx {
        panel_target(ctx, &case, by, Permissions::MODERATE_MEMBERS).await?;
    }
    let name = format!("panel: {by_name}");
    unwarn(ctx, &case, (by, &name)).await
}

pub(super) async fn panel_lift(
    ctx: &Context,
    guild: u64,
    id: i64,
    by: u64,
    by_name: &str,
) -> ModResult<Case> {
    let _mutation = MUTATIONS.lock().await;
    let case = case_for(guild, id)?;
    let (kind, required) = match case.kind {
        Kind::Timeout
            if case.active
                && case
                    .expires_at
                    .is_some_and(|end| end > Utc::now().timestamp()) =>
        {
            (Kind::Untimeout, Permissions::MODERATE_MEMBERS)
        }
        Kind::Ban if case.active => (Kind::Unban, Permissions::BAN_MEMBERS),
        _ => {
            return Err(ModError::Conflict(
                "That case has no active ban or timeout to lift.".into(),
            ));
        }
    };
    let target = panel_target(ctx, &case, by, required).await?;
    if case.kind == Kind::Ban {
        recover_pending_ban(ctx, case.guild_id, case.target_id).await?;
        if !case_for(guild, id)?.active {
            return Err(ModError::Conflict("That ban is no longer active.".into()));
        }
    }
    check_live_sanction(ctx, &case, &target).await?;
    let mut draft = followup(
        &case,
        kind,
        (by, &format!("panel: {by_name}")),
        "Lifted from the panel",
    );
    member_action(ctx, &mut draft, 0).await
}

pub(super) async fn panel_change_duration(
    ctx: &Context,
    guild: u64,
    id: i64,
    by: u64,
    value: &str,
) -> ModResult<Case> {
    let _mutation = MUTATIONS.lock().await;
    let case = case_for(guild, id)?;
    let required = match case.kind {
        Kind::Ban => Permissions::BAN_MEMBERS,
        Kind::Timeout => Permissions::MODERATE_MEMBERS,
        _ => {
            return Err(ModError::Conflict(
                "Choose an active timeout or temporary ban case.".into(),
            ));
        }
    };
    let moderator =
        Moderator::check(ctx, GuildId::new(guild), UserId::new(by), None, required).await?;
    let target = moderator
        .target(ctx, UserId::new(case.target_id), false)
        .await?;
    change_duration(ctx, &case, value, &moderator, &target).await
}

pub(super) async fn panel_lockdown(
    ctx: &Context,
    guild: u64,
    by: u64,
    lock: bool,
) -> ModResult<String> {
    let _mutation = MUTATIONS.lock().await;
    let moderator = Moderator::load(ctx, GuildId::new(guild), UserId::new(by)).await?;
    channel_actions::lockdown(
        ctx,
        &moderator,
        lock,
        &audit_reason(
            moderator.name(),
            if lock { "Lockdown on" } else { "Lockdown off" },
        ),
    )
    .await
    .map_err(ModError::Invalid)
}

async fn panel_target(
    ctx: &Context,
    case: &Case,
    by: u64,
    permission: Permissions,
) -> ModResult<Target> {
    let moderator = Moderator::check(
        ctx,
        GuildId::new(case.guild_id),
        UserId::new(by),
        None,
        permission,
    )
    .await?;
    moderator
        .target(ctx, UserId::new(case.target_id), false)
        .await
}

async fn check_live_sanction(ctx: &Context, case: &Case, target: &Target) -> ModResult<()> {
    let message = if case.kind == Kind::Timeout {
        if target.timeout_until == case.expires_at {
            return Ok(());
        }
        "That timeout has changed in Discord. Check the member’s current timeout."
    } else {
        match tracked_ban(ctx, case).await? {
            TrackedBan::Current => return Ok(()),
            TrackedBan::Gone => "That user is already unbanned.",
            TrackedBan::Replaced => "That ban was replaced. Check the current ban in Discord.",
        }
    };
    db()?.lock().deactivate(case.id)?;
    Err(ModError::Conflict(message.into()))
}

#[derive(Clone, Copy)]
enum Listing {
    Warnings(UserId),
    History(UserId),
}

impl Listing {
    fn kind(self) -> &'static str {
        match self {
            Self::Warnings(_) => "warnings",
            Self::History(_) => "modlogs",
        }
    }

    fn user(self) -> UserId {
        match self {
            Self::Warnings(user) | Self::History(user) => user,
        }
    }

    fn title(self) -> String {
        match self {
            Self::Warnings(user) => format!("Warnings for <@{user}>"),
            Self::History(user) => format!("Moderation history for <@{user}>"),
        }
    }
}

fn listing_page(
    guild: u64,
    viewer: u64,
    listing: Listing,
    page: u32,
) -> ModResult<EditInteractionResponse> {
    let offset = page
        .checked_mul(PAGE_SIZE)
        .ok_or_else(|| ModError::Invalid("That page is unavailable.".into()))?;
    let (cases, total) = db()?.lock().list(
        &Filter {
            guild_id: guild,
            target_id: Some(listing.user().get()),
            active_warnings: matches!(listing, Listing::Warnings(_)),
            ..Filter::default()
        },
        PAGE_SIZE,
        offset,
    )?;
    let mut header = listing.title();
    if cases.is_empty() {
        header.push_str(if total == 0 {
            "\nNo cases to show."
        } else {
            "\nNo cases on this page."
        });
    }
    // Mentions in the heading render as names without sending a ping.
    let mut embed = CreateEmbed::new().description(header);
    for case in &cases {
        let reason = if case.reason.is_empty() {
            "No reason given"
        } else {
            &case.reason
        };
        let removed = if case.deleted { " · Removed" } else { "" };
        let details = format!(
            "<t:{}:f> · {}{removed}\n{reason}",
            case.created_at,
            clean_name(&case.moderator_name)
        );
        embed = embed.field(
            format!("#{} · {}", case.id, case.kind.label()),
            details,
            false,
        );
    }
    let pages = 1
        .max(total.div_euclid(i64::from(PAGE_SIZE)) + i64::from(total % i64::from(PAGE_SIZE) != 0));
    let mut rows = Vec::new();
    if pages > 1 || page > 0 {
        let button = |label: &str, target: u32, disabled: bool| {
            CreateButton::new(format!(
                "{PREFIX}{}:{viewer}:{}:{target}",
                listing.kind(),
                listing.user()
            ))
            .label(label)
            .disabled(disabled)
        };
        rows.push(CreateActionRow::Buttons(vec![
            button("Previous", page.saturating_sub(1), page == 0),
            button("Next", page + 1, i64::from(page) + 1 >= pages),
        ]));
        embed = embed.footer(CreateEmbedFooter::new(format!(
            "Page {} of {pages}",
            page + 1
        )));
    }
    Ok(reply("").embed(embed).components(rows))
}

enum Outcome {
    View(EditInteractionResponse),
    Action(Case),
}

async fn execute(
    ctx: &Context,
    command: &CommandInteraction,
    guild: GuildId,
) -> ModResult<Outcome> {
    let name = command.data.name.as_str();
    let options = &command.data.options;
    let required =
        permission(name).ok_or_else(|| ModError::Invalid("Choose a moderation action.".into()))?;
    if matches!(name, "purge" | "lock" | "unlock" | "slowmode") {
        let message = channel_actions::run(ctx, command, name, options)
            .await
            .map_err(ModError::Invalid)?;
        return Ok(Outcome::View(reply(message)));
    }
    let moderator = Moderator::check(
        ctx,
        guild,
        command.user.id,
        Some(command.channel_id),
        required,
    )
    .await?;
    let guild = guild.get();
    let by = (moderator.id(), moderator.name());
    let view = match name {
        "warn" | "timeout" | "untimeout" | "kick" | "ban" | "unban" => {
            return Ok(Outcome::Action(
                run_member(ctx, &moderator, name, options).await?,
            ));
        }
        "warnings" | "modlogs" => {
            let target = moderator
                .target(ctx, user_arg(name, options)?, false)
                .await?;
            let listing = if name == "warnings" {
                Listing::Warnings(target.id)
            } else {
                Listing::History(target.id)
            };
            listing_page(guild, moderator.id(), listing, 0)?
        }
        "case" | "reason" | "unwarn" => {
            let case = case_for(guild, case_id(options)?)?;
            moderator
                .target(ctx, UserId::new(case.target_id), false)
                .await?;
            match name {
                "reason" => {
                    let updated = edit_reason(
                        Some(ctx),
                        &case,
                        string(options, "reason").unwrap_or_default(),
                        None,
                    )
                    .await?;
                    reply(format!("Updated the reason for case #{}.", updated.id))
                }
                "unwarn" => return Ok(Outcome::Action(unwarn(Some(ctx), &case, by).await?)),
                _ => reply("").embed(case_embed(&case)),
            }
        }
        _ => return Err(ModError::Invalid("Choose a moderation action.".into())),
    };
    Ok(Outcome::View(view))
}

pub async fn on_command(ctx: &Context, command: &CommandInteraction) {
    let Some(guild) = command.guild_id else {
        let _ = command
            .create_response(&ctx.http, ephemeral("Use this command in the server."))
            .await;
        return;
    };
    let (log_ctx, log_command) = (ctx.clone(), command.clone());
    tokio::spawn(async move { post_command_log(&log_ctx, &log_command, guild).await });
    if !control::on("VIZIER_MOD", false) {
        let _ = command.create_response(&ctx.http, ephemeral(OFF)).await;
        return;
    }
    if let Err(error) = command.defer_ephemeral(&ctx.http).await {
        tracing::warn!(%error, "mod: could not acknowledge the command");
        return;
    }
    let _mutation = if matches!(
        command.data.name.as_str(),
        "warnings" | "case" | "modlogs" | "purge" | "slowmode"
    ) {
        None
    } else {
        Some(MUTATIONS.lock().await)
    };

    let result = match db() {
        Ok(_) => execute(ctx, command, guild).await,
        Err(error) => Err(error),
    };
    let (response, warning) = match result {
        Ok(Outcome::View(response)) => (response, None),
        Ok(Outcome::Action(case)) => {
            public_notice(ctx, command.channel_id, &case).await;
            let response = reply(format!(
                "Case #{} · {} recorded.",
                case.id,
                case.kind.label()
            ));
            (response, (case.kind == Kind::Warn).then_some(case))
        }
        Err(error) => (reply(error.to_string()), None),
    };
    if let Err(error) = command.edit_response(&ctx.http, response).await {
        tracing::warn!(%error, "mod: could not reply to the moderator");
    }
    if let Some(warning) = warning
        && let Err(error) = escalate(ctx, &warning, command.channel_id).await
    {
        tracing::warn!(case = warning.id, %error, "mod: warning escalation did not finish");
    }
}

pub fn owns_component(id: &str) -> bool {
    id.starts_with(PREFIX)
}

fn page_button(id: &str) -> Option<(u64, Listing, u32)> {
    let mut parts = id.strip_prefix(PREFIX)?.split(':');
    let kind = parts.next()?;
    let owner = parts.next()?.parse().ok()?;
    let target: u64 = parts.next()?.parse().ok()?;
    let page = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let listing = match (kind, target) {
        ("warnings", target) if target != 0 => Listing::Warnings(UserId::new(target)),
        ("modlogs", target) if target != 0 => Listing::History(UserId::new(target)),
        _ => return None,
    };
    Some((owner, listing, page))
}

async fn move_page(
    ctx: &Context,
    component: &ComponentInteraction,
    listing: Listing,
    page: u32,
) -> ModResult<EditInteractionResponse> {
    let guild = component
        .guild_id
        .ok_or_else(|| ModError::Invalid("Use this button in the server.".into()))?;
    let moderator = Moderator::check(
        ctx,
        guild,
        component.user.id,
        Some(component.channel_id),
        Permissions::MODERATE_MEMBERS,
    )
    .await?;
    moderator.target(ctx, listing.user(), false).await?;
    listing_page(guild.get(), moderator.id(), listing, page)
}

pub async fn on_component(ctx: &Context, component: &ComponentInteraction) {
    if !control::on("VIZIER_MOD", false) {
        let _ = component.create_response(&ctx.http, ephemeral(OFF)).await;
        return;
    }
    let Some((owner, listing, page)) = page_button(&component.data.custom_id) else {
        let _ = component
            .create_response(&ctx.http, ephemeral("That moderation page has expired."))
            .await;
        return;
    };
    if component.user.id.get() != owner {
        let _ = component
            .create_response(
                &ctx.http,
                ephemeral("Open your own moderation list to use the buttons."),
            )
            .await;
        return;
    }
    if component
        .create_response(&ctx.http, CreateInteractionResponse::Acknowledge)
        .await
        .is_err()
    {
        return;
    }
    let response = move_page(ctx, component, listing, page)
        .await
        .unwrap_or_else(|error| {
            reply(error.to_string())
                .embeds(Vec::new())
                .components(Vec::new())
        });
    if let Err(error) = component.edit_response(&ctx.http, response).await {
        tracing::warn!(%error, "mod: could not move the moderation page");
    }
}

pub async fn on_modal(ctx: &Context, modal: &ModalInteraction) {
    let message = if control::on("VIZIER_MOD", false) {
        "That moderation form has expired."
    } else {
        OFF
    };
    let _ = modal.create_response(&ctx.http, ephemeral(message)).await;
}

#[derive(PartialEq, Eq)]
enum TrackedBan {
    Gone,
    Current,
    Replaced,
}

async fn newer_external_ban(ctx: &Context, guild: GuildId, user: UserId, created_at: i64) -> bool {
    use serenity::model::guild::audit_log::{Action, MemberAction};

    let mut before = None;
    loop {
        let logs = guild
            .audit_logs(
                &ctx.http,
                Some(Action::Member(MemberAction::BanAdd)),
                None,
                before,
                Some(100),
            )
            .await;
        let logs = match logs {
            Ok(logs) => logs,
            Err(error) => {
                tracing::debug!(%guild, %user, %error, "mod: could not check Discord ban audit history");
                return false;
            }
        };
        for entry in &logs.entries {
            if entry.id.created_at().unix_timestamp() < created_at {
                return false;
            }
            if entry
                .target_id
                .is_some_and(|target| target.get() == user.get())
            {
                return entry.user_id != ctx.cache.current_user().id;
            }
        }
        if logs.entries.len() < 100 {
            return false;
        }
        let next = logs.entries.last().map(|entry| entry.id);
        if next == before {
            return false;
        }
        before = next;
    }
}

async fn tracked_ban(ctx: &Context, case: &Case) -> ModResult<TrackedBan> {
    let guild = GuildId::new(case.guild_id);
    let user = UserId::new(case.target_id);
    let Some(ban) = guild.get_ban(&ctx.http, user).await.map_err(failed)? else {
        return Ok(TrackedBan::Gone);
    };
    // The original Discord audit reason stays fixed even when a moderator
    // edits the recorded reason. Check the audit actor too when available.
    if ban.reason != case.ban_audit_reason
        || (case.expires_at.is_some() && case.ban_audit_reason.is_none())
        || newer_external_ban(ctx, guild, user, case.created_at).await
    {
        return Ok(TrackedBan::Replaced);
    }
    Ok(TrackedBan::Current)
}

async fn remove_ban(ctx: &Context, guild: GuildId, user: UserId, reason: &str) -> ModResult<()> {
    match ctx.http.remove_ban(guild, user, Some(reason)).await {
        Ok(()) => Ok(()),
        Err(error) if discord_status(&error) == Some((404, 10026)) => Ok(()),
        Err(error) => Err(failed(error)),
    }
}

/// Reconcile a ban operation that may have crossed the Discord/SQLite boundary
/// before a request failed or the process stopped. The mutation lock is held.
async fn recover_pending_ban(ctx: &Context, guild_id: u64, target_id: u64) -> ModResult<()> {
    let pending = db()?.lock().pending_ban(guild_id, target_id)?;
    let Some((mut draft, applied)) = pending else {
        return Ok(());
    };
    let guild = GuildId::new(guild_id);
    let user = UserId::new(target_id);
    let current = guild.get_ban(&ctx.http, user).await.map_err(failed)?;
    let mut receipt = None;
    match current {
        Some(ban) if draft.kind == Kind::Ban && draft.duration_secs.is_none() => {
            // A confirmed permanent ban supersedes a prior timer, including
            // when Discord kept the old ban and its reason.
            draft.ban_audit_reason = ban.reason;
        }
        Some(ban)
            if ban.reason.is_some()
                && ban.reason == draft.ban_audit_reason
                && !newer_external_ban(ctx, guild, user, draft.created_at).await =>
        {
            if draft.kind == Kind::Softban {
                db()?.lock().mark_ban_applied(guild_id, target_id)?;
                let audit = audit_reason(&draft.moderator_name, &draft.reason);
                receipt = expect_actionlog_ban(guild, user, false, &audit);
                remove_ban(ctx, guild, user, &audit).await?;
            }
        }
        None if draft.kind == Kind::Softban && applied => {}
        _ => {
            db()?.lock().clear_pending_ban(guild_id, target_id)?;
            return Ok(());
        }
    }
    let case = db()?.lock().record_pending_ban(&draft, case_start())?;
    if let Some(receipt) = receipt {
        receipt.send_replace(Some(case.clone()));
    }
    post_log(ctx, &case).await;
    Ok(())
}

async fn expire_ban(ctx: &Context, original: &Case) -> ModResult<()> {
    let _mutation = MUTATIONS.lock().await;
    let state = case_for(original.guild_id, original.id)?;
    let now = Utc::now().timestamp();
    if !state.active || state.kind != Kind::Ban || state.expires_at.is_none_or(|end| end > now) {
        return Ok(());
    }
    if db()?
        .lock()
        .pending_ban(state.guild_id, state.target_id)?
        .is_some()
    {
        return Ok(());
    }
    let (bot_id, bot_name) = bot(ctx);
    let draft = followup(
        &state,
        Kind::ExpiredUnban,
        (bot_id, &bot_name),
        "Temporary ban expired",
    );
    let receipt = match tracked_ban(ctx, &state).await? {
        TrackedBan::Replaced => {
            db()?.lock().deactivate(state.id)?;
            tracing::info!(
                case = state.id,
                "mod: Discord ban differed from the recorded temporary ban"
            );
            return Ok(());
        }
        TrackedBan::Current => {
            let reason = audit_reason(&bot_name, &draft.reason);
            let guild = GuildId::new(state.guild_id);
            let user = UserId::new(state.target_id);
            let receipt = expect_actionlog_ban(guild, user, false, &reason);
            remove_ban(ctx, guild, user, &reason).await?;
            receipt
        }
        // The previous process can have completed the Discord call before
        // saving the case. Do not issue another unban for a missing ban.
        TrackedBan::Gone => None,
    };
    let recorded = db()?
        .lock()
        .expire_ban(state.id, now, &draft, case_start())?;
    if let Some(recorded) = recorded {
        if let Some(receipt) = receipt {
            receipt.send_replace(Some(recorded.clone()));
        }
        post_log(ctx, &recorded).await;
    }
    Ok(())
}

pub fn spawn(ctx: Context) {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(45));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            let pending = db().and_then(|db| Ok(db.lock().pending_bans()?));
            match pending {
                Ok(pending) => {
                    for (draft, _) in pending {
                        let _mutation = MUTATIONS.lock().await;
                        if let Err(error) =
                            recover_pending_ban(&ctx, draft.guild_id, draft.target_id).await
                        {
                            tracing::warn!(target = draft.target_id, %error, "mod: ban recovery will retry");
                        }
                    }
                }
                Err(error) => tracing::warn!(%error, "mod: could not read pending bans"),
            }
            let cases = db().and_then(|db| Ok(db.lock().expired_bans(Utc::now().timestamp())?));
            match cases {
                Ok(cases) => {
                    for case in cases {
                        if let Err(error) = expire_ban(&ctx, &case).await {
                            tracing::warn!(case = case.id, %error, "mod: temporary ban expiry will retry");
                        }
                    }
                }
                Err(error) => tracing::warn!(%error, "mod: could not read temporary ban expiries"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actionlog_ban_receipt_matches_the_gateway_event_and_yields_the_case() {
        let guild = GuildId::new(24);
        let user = UserId::new(42);
        let started = Instant::now();
        let (sender, case) = watch::channel(None);
        BAN_RECEIPTS.lock().push_back(BanReceipt {
            guild,
            user,
            banned: true,
            started,
            audit_reason: "Mod: Spam".into(),
            case,
        });
        assert!(take_actionlog_ban(guild, user, false, None, started).is_none());
        assert!(take_actionlog_ban(guild, user, true, Some("Other mod: Spam"), started).is_none());
        let receipt = take_actionlog_ban(guild, user, true, Some("Mod: Spam"), started).unwrap();
        assert!(receipt.borrow().is_none());

        let draft = draft(
            guild.get(),
            Kind::Ban,
            (user.get(), "Member"),
            (27, "Mod"),
            "Spam",
        );
        let case = Store::in_memory()
            .unwrap()
            .record(&draft, store::DEFAULT_CASE_START)
            .unwrap();
        sender.send_replace(Some(case));
        let received = receipt.borrow();
        let received = received.as_ref().unwrap();
        assert_eq!(received.id, 139);
        assert_eq!(received.reason, "Spam");
        assert!(take_actionlog_ban(guild, user, true, None, started).is_none());
    }

    #[test]
    fn durations_accept_words_and_combined_units() {
        for (text, seconds) in [
            ("10m", 600),
            ("2h", 7200),
            ("1d", DAY),
            ("2w", 14 * DAY),
            ("30 mins", 1800),
            ("3 days", 3 * DAY),
            ("1h30m", 5400),
            (" 2 HOURS 15 min ", 8100),
        ] {
            assert_eq!(parse_duration(text), Some(seconds), "{text}");
        }
        assert_eq!(duration_words(7200), "2 hours");
        assert_eq!(duration_words(5400), "1 hour 30 minutes");
    }

    #[test]
    fn invalid_durations_and_the_timeout_cap() {
        for text in [
            "",
            "0m",
            "0h0m",
            "5",
            "soon",
            "1h later",
            "-3m",
            "1.5h",
            "999999999999999999999999w",
            "🦀",
        ] {
            assert!(parse_duration(text).is_none(), "{text}");
        }
        assert_eq!(duration("4 weeks", true).unwrap(), 28 * DAY);
        assert!(duration("28d1s", true).is_err());
        assert_eq!(duration("5 weeks", false).unwrap(), 35 * DAY);
    }

    #[test]
    fn role_hierarchy_checks_owner_and_both_highest_roles() {
        assert_eq!(hierarchy(3, 2, 4, false, false), Ok(()));
        assert_eq!(
            hierarchy(3, 3, 4, false, false),
            Err(HierarchyRefusal::InvokerRole)
        );
        assert_eq!(
            hierarchy(3, 4, 5, false, false),
            Err(HierarchyRefusal::InvokerRole)
        );
        assert_eq!(
            hierarchy(3, 2, 2, false, false),
            Err(HierarchyRefusal::BotRole)
        );
        assert_eq!(
            hierarchy(3, 2, 1, false, false),
            Err(HierarchyRefusal::BotRole)
        );
        assert_eq!(hierarchy(0, 2, 3, true, false), Ok(()));
        assert_eq!(
            hierarchy(0, 2, 2, true, false),
            Err(HierarchyRefusal::BotRole)
        );
        assert_eq!(
            hierarchy(10, 0, 10, false, true),
            Err(HierarchyRefusal::Owner)
        );
    }

    #[test]
    fn moderation_commands_are_guild_only_with_their_own_permissions() {
        use super::super::{MONTH_OFF, PAUSED_OFF, RETIRED_COMMANDS};

        let expected = [
            ("warn", Permissions::MODERATE_MEMBERS),
            ("warnings", Permissions::MODERATE_MEMBERS),
            ("unwarn", Permissions::MODERATE_MEMBERS),
            ("timeout", Permissions::MODERATE_MEMBERS),
            ("untimeout", Permissions::MODERATE_MEMBERS),
            ("kick", Permissions::KICK_MEMBERS),
            ("ban", Permissions::BAN_MEMBERS),
            ("unban", Permissions::BAN_MEMBERS),
            ("purge", Permissions::MANAGE_MESSAGES),
            ("lock", Permissions::MANAGE_CHANNELS),
            ("unlock", Permissions::MANAGE_CHANNELS),
            ("slowmode", Permissions::MANAGE_CHANNELS),
            ("case", Permissions::MODERATE_MEMBERS),
            ("reason", Permissions::MODERATE_MEMBERS),
            ("modlogs", Permissions::MODERATE_MEMBERS),
        ];
        let commands = serde_json::to_value(builders()).unwrap();
        let commands = commands.as_array().unwrap();
        assert_eq!(commands.len(), expected.len());
        for (name, required) in expected {
            let command = commands
                .iter()
                .find(|command| command["name"] == name)
                .unwrap();
            assert_eq!(command["contexts"], serde_json::json!([0]));
            assert_eq!(
                command["default_member_permissions"],
                required.bits().to_string()
            );
            assert_eq!(permission(name), Some(required));
            assert!(!MONTH_OFF.contains(&name));
            assert!(!PAUSED_OFF.contains(&name));
            assert!(!RETIRED_COMMANDS.contains(&name));
        }
        for removed in [
            "mod",
            "softban",
            "note",
            "duration",
            "moderations",
            "lockdown",
        ] {
            assert!(!owns_command(removed));
        }
        let options = |name| {
            commands
                .iter()
                .find(|command| command["name"] == name)
                .unwrap()["options"]
                .as_array()
                .unwrap()
        };
        let timeout_duration = options("timeout")
            .iter()
            .find(|option| option["name"] == "duration")
            .unwrap();
        assert_eq!(timeout_duration["required"], true);
        for (name, kind) in [("duration", 3), ("delete_messages", 4), ("softban", 5)] {
            let option = options("ban")
                .iter()
                .find(|option| option["name"] == name)
                .unwrap();
            assert_eq!(option["type"], kind);
            assert_ne!(option["required"], true);
        }
    }

    #[test]
    fn top_level_ban_options_select_permanent_temporary_and_soft_bans() {
        let option = |value| serde_json::from_value::<CommandDataOption>(value).unwrap();
        let duration = || option(serde_json::json!({"name": "duration", "type": 3, "value": "2h"}));
        let softban = || option(serde_json::json!({"name": "softban", "type": 5, "value": true}));
        let deletion =
            || option(serde_json::json!({"name": "delete_messages", "type": 4, "value": 3600}));

        assert_eq!(
            member_action_options("ban", &[]).unwrap(),
            (Kind::Ban, None, 0)
        );
        assert_eq!(
            member_action_options("ban", &[duration(), deletion()]).unwrap(),
            (Kind::Ban, Some(7200), 3600)
        );
        assert_eq!(
            member_action_options("ban", &[softban()]).unwrap(),
            (Kind::Softban, None, DAY as u32)
        );
        assert_eq!(
            member_action_options("ban", &[softban(), deletion()]).unwrap(),
            (Kind::Softban, None, 3600)
        );
        assert!(member_action_options("ban", &[softban(), duration()]).is_err());
        assert!(member_action_options("timeout", &[]).is_err());
    }

    #[test]
    fn audit_reason_leaves_room_for_percent_encoding() {
        let reason = audit_reason("Mod", &"🦀".repeat(200));
        assert!(reason.starts_with("Mod: "));
        let encoded_len: usize = reason
            .bytes()
            .map(|byte| if byte.is_ascii_alphanumeric() { 1 } else { 3 })
            .sum();
        assert!(encoded_len <= 512);
        assert!(encoded_len + 12 > 512);
    }
}
