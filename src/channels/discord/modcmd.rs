//! Human-run moderation commands, numbered case notices, and temporary ban expiry.

mod channel_actions;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use serenity::all::{
    Channel, ChannelId, CommandDataOption, CommandDataOptionValue, CommandInteraction,
    CommandOptionType, ComponentInteraction, Context, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateCommand, CreateCommandOption, CreateEmbed, CreateEmbedFooter,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage,
    EditInteractionResponse, EditMember, EditMessage, Error as DiscordError, GuildId,
    InteractionContext, Member, MessageId, ModalInteraction, PartialGuild, Permissions, Timestamp,
    UserId,
};
use serenity::http::{HttpError, LightMethod, Request, Route};
use tokio::sync::Mutex;

use super::control::{self, members};
use super::modcmd_store::{self as store, Case, Filter, Kind, NewCase, Store};

pub const COMMAND: &str = "mod";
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

fn user_arg(sub: &str, options: &[CommandDataOption]) -> ModResult<UserId> {
    let selected = user_option(options);
    let pasted = (sub == "unban")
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

pub fn builder() -> CreateCommand {
    use CommandOptionType::{Boolean, Channel, Integer, String, SubCommand, User};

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
    let sub = |name: &str, description: &str, options: Vec<CreateCommandOption>| {
        options.into_iter().fold(
            CreateCommandOption::new(SubCommand, name, description),
            CreateCommandOption::add_sub_option,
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
    let options = [
        sub("warn", "Warn a member", vec![user(), reason(true)]),
        sub("warnings", "Show a member’s active warnings", vec![user()]),
        sub("unwarn", "Remove a warning by case number", vec![number()]),
        sub(
            "timeout",
            "Time out a member",
            vec![user(), duration(true), reason(false)],
        ),
        sub(
            "untimeout",
            "Lift a member’s timeout",
            vec![user(), reason(false)],
        ),
        sub("kick", "Kick a member", vec![user(), reason(false)]),
        sub(
            "ban",
            "Ban a user. Leave duration empty for a permanent ban",
            vec![user(), reason(false), duration(false), delete_messages],
        ),
        sub(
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
        sub(
            "softban",
            "Kick a member and delete one day of their messages",
            vec![user(), reason(false)],
        ),
        sub(
            "duration",
            "Change a timeout or temporary ban’s length",
            vec![number(), duration(true)],
        ),
        sub(
            "moderations",
            "Show active temporary bans and timeouts",
            vec![],
        ),
        sub(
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
        sub(
            "lock",
            "Stop everyone from sending messages in a channel",
            vec![channel(), reason(false)],
        ),
        sub(
            "unlock",
            "Restore the channel’s permissions from before the lock",
            vec![channel()],
        ),
        sub(
            "lockdown",
            "Lock or unlock the configured channels",
            vec![
                CreateCommandOption::new(String, "state", "Lock or unlock")
                    .required(true)
                    .add_string_choice("On", "on")
                    .add_string_choice("Off", "off"),
            ],
        ),
        sub(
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
        sub("case", "Show one moderation case", vec![number()]),
        sub(
            "reason",
            "Edit a case’s reason",
            vec![number(), reason(true)],
        ),
        sub(
            "modlogs",
            "Show a member’s moderation history",
            vec![user()],
        ),
        sub(
            "note",
            "Append a private note about a member",
            vec![
                user(),
                CreateCommandOption::new(String, "text", "Your note")
                    .required(true)
                    .max_length(members::MAX_NOTE_CHARS as u16),
            ],
        ),
    ];

    let command = CreateCommand::new(COMMAND)
        .description("Moderate members, manage channels and look up cases")
        .default_member_permissions(Permissions::MODERATE_MEMBERS)
        .contexts(vec![InteractionContext::Guild]);
    options.into_iter().fold(command, CreateCommand::add_option)
}

fn permission(sub: &str) -> Option<Permissions> {
    Some(match sub {
        "warn" | "unwarn" | "warnings" | "timeout" | "untimeout" | "note" | "case" | "reason"
        | "modlogs" | "moderations" | "duration" => Permissions::MODERATE_MEMBERS,
        "kick" => Permissions::KICK_MEMBERS,
        "ban" | "unban" | "softban" => Permissions::BAN_MEMBERS,
        "purge" => Permissions::MANAGE_MESSAGES,
        "lock" | "unlock" | "lockdown" | "slowmode" => Permissions::MANAGE_CHANNELS,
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
        let timeout_until = member
            .and_then(|member| member.communication_disabled_until)
            .map(|end| end.unix_timestamp());
        Ok(Target {
            id,
            name,
            administrator,
            timeout_until,
        })
    }
}

struct Target {
    id: UserId,
    name: String,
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
    result
}

fn case_embed(case: &Case) -> CreateEmbed {
    let reason = if case.reason.is_empty() {
        format!("No reason given — use /mod reason {}", case.id)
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

async fn post_log(ctx: &Context, case: &Case) {
    let Some(id) = control::id("VIZIER_MOD_LOG_CHANNEL").filter(|id| *id != 0) else {
        return;
    };
    let channel = ChannelId::new(id);
    match channel.to_channel(ctx).await {
        Ok(Channel::Guild(channel)) if channel.guild_id.get() == case.guild_id => {}
        _ => {
            tracing::warn!(case = case.id, %channel, "mod: log channel is unavailable in this server");
            return;
        }
    }
    let message = channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(case_embed(case))
                .allowed_mentions(quiet_mentions()),
        )
        .await;
    match message {
        Ok(message) => {
            if let Err(error) =
                db().and_then(|db| Ok(db.lock().set_log(case.id, id, message.id.get())?))
            {
                tracing::error!(case = case.id, %error, "mod: could not save the log message");
            }
        }
        Err(error) => tracing::warn!(case = case.id, %error, "mod: could not post the case log"),
    }
}

async fn update_log(ctx: Option<&Context>, case: &Case) -> ModResult<()> {
    let (Some(channel), Some(message)) = (case.log_channel_id, case.log_message_id) else {
        return Ok(());
    };
    let ctx = ctx.ok_or_else(|| {
        ModError::Unavailable("Discord is unavailable. Try again to update the case log.".into())
    })?;
    let result = ChannelId::new(channel)
        .edit_message(
            &ctx.http,
            MessageId::new(message),
            EditMessage::new()
                .embed(case_embed(case))
                .allowed_mentions(quiet_mentions()),
        )
        .await;
    match result {
        Ok(_) => Ok(()),
        Err(error) if matches!(discord_status(&error), Some((404, 10003 | 10008))) => {
            tracing::warn!(case = case.id, "mod: the original case log post is gone");
            Ok(())
        }
        Err(error) => Err(failed(error)),
    }
}

async fn record(ctx: Option<&Context>, draft: &NewCase) -> ModResult<Case> {
    let case = db()?.lock().record(draft)?;
    if let Some(ctx) = ctx {
        post_log(ctx, &case).await;
    }
    Ok(case)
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

async fn public_line(ctx: &Context, channel: ChannelId, case: &Case) {
    if !control::on("VIZIER_MOD_PUBLIC", true) {
        return;
    }
    let name = clean_name(&case.target_name);
    let line = match case.kind {
        Kind::Warn => format!("⚠️ **{name}** was warned."),
        Kind::Unwarn => format!("A warning for **{name}** was removed."),
        Kind::Timeout => format!("**{name}** was timed out."),
        Kind::Untimeout => format!("**{name}**’s timeout was lifted."),
        Kind::Kick => format!("**{name}** was kicked."),
        Kind::Ban => format!("**{name}** was banned."),
        Kind::Unban => format!("**{name}** was unbanned."),
        Kind::Softban => format!("**{name}** was softbanned."),
        _ => return,
    };
    if let Err(error) = channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .content(line)
                .allowed_mentions(quiet_mentions()),
        )
        .await
    {
        tracing::warn!(case = case.id, %error, "mod: could not post the public line");
    }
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
            "That user is already banned. Use /mod duration to change a temporary ban.".into(),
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
            return finish_ban(ctx, draft).await;
        }
        Kind::Unban => ctx
            .http
            .remove_ban(guild, user, Some(&audit))
            .await
            .map_err(failed)?,
        _ => {
            return Err(ModError::Invalid(
                "That action is not available here.".into(),
            ));
        }
    }
    record(Some(ctx), draft).await
}

fn delete_seconds(kind: Kind, options: &[CommandDataOption]) -> ModResult<u32> {
    if kind == Kind::Softban {
        return Ok(DAY as u32);
    }
    let seconds = integer(options, "delete_messages").unwrap_or(0);
    match seconds {
        0 | 3600 | DAY | 604_800 => Ok(seconds as u32),
        _ => Err(ModError::Invalid(
            "Choose one of the message deletion options.".into(),
        )),
    }
}

async fn run_member(
    ctx: &Context,
    moderator: &Moderator,
    sub: &str,
    options: &[CommandDataOption],
) -> ModResult<Case> {
    let kind = Kind::from_key(sub)
        .ok_or_else(|| ModError::Invalid("Choose a moderation action.".into()))?;
    let guild = moderator.guild.id.get();
    let target = moderator
        .target(
            ctx,
            user_arg(sub, options)?,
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
    let length = string(options, "duration").unwrap_or_default().trim();
    let length = match kind {
        Kind::Timeout => Some(duration(length, true)?),
        Kind::Ban if !length.is_empty() => Some(duration(length, false)?),
        _ => None,
    };
    let mut draft = draft(
        guild,
        kind,
        (target.id.get(), &target.name),
        (moderator.id(), moderator.name()),
        reason,
    );
    draft.duration_secs = length;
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
    member_action(ctx, &mut draft, delete_seconds(kind, options)?).await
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
                .edit_reason_record(case.id, reason, &draft)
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
        .unwarn(case.id, &draft)?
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

async fn note(
    ctx: &Context,
    moderator: &Moderator,
    target: &Target,
    text: &str,
) -> ModResult<Case> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ModError::Invalid("Enter a note first.".into()));
    }
    let mut note = members::get(target.id.get())
        .unwrap_or_else(|| members::MemberNote::blank(target.id.get(), &target.name))
        .marked_by_mod();
    if !note.notes.is_empty() {
        note.notes.push('\n');
    }
    note.notes.push_str(text);
    note.name.clone_from(&target.name);
    note.use_in_replies = false;
    members::validate(&note).map_err(ModError::Invalid)?;
    members::save(&note, moderator.id()).map_err(|error| {
        tracing::error!(%error, "mod: could not save the member note");
        ModError::Store
    })?;
    let draft = draft(
        moderator.guild.id.get(),
        Kind::Note,
        (target.id.get(), &target.name),
        (moderator.id(), moderator.name()),
        "Private member note added",
    );
    record(Some(ctx), &draft).await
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
    public_line(ctx, channel, &case).await;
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
    Timed,
}

impl Listing {
    fn kind(self) -> &'static str {
        match self {
            Self::Warnings(_) => "warnings",
            Self::History(_) => "modlogs",
            Self::Timed => "moderations",
        }
    }

    fn id(self) -> u64 {
        match self {
            Self::Warnings(user) | Self::History(user) => user.get(),
            Self::Timed => 0,
        }
    }

    fn title(self) -> String {
        match self {
            Self::Warnings(user) => format!("Warnings for <@{user}>"),
            Self::History(user) => format!("Moderation history for <@{user}>"),
            Self::Timed => "Active bans and timeouts".into(),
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
    let now = Utc::now().timestamp();
    let (cases, total) = {
        let db = db()?.lock();
        match listing {
            Listing::Warnings(user) | Listing::History(user) => db.list(
                &Filter {
                    guild_id: guild,
                    target_id: Some(user.get()),
                    active_warnings: matches!(listing, Listing::Warnings(_)),
                    ..Filter::default()
                },
                PAGE_SIZE,
                offset,
            )?,
            Listing::Timed => {
                let cases = db.active_timed(guild, now)?;
                let total = cases.len() as i64;
                (
                    cases
                        .into_iter()
                        .skip(offset as usize)
                        .take(PAGE_SIZE as usize)
                        .collect(),
                    total,
                )
            }
        }
    };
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
        let details = match listing {
            Listing::Timed => {
                let end = case.expires_at.unwrap_or(now);
                let left = if end <= now {
                    "Unban due".into()
                } else {
                    format!("{} left", duration_words(end - now))
                };
                format!("<@{}> · {left}", case.target_id)
            }
            _ => {
                let reason = if case.reason.is_empty() {
                    "No reason given"
                } else {
                    &case.reason
                };
                let removed = if case.deleted { " · Removed" } else { "" };
                format!(
                    "<t:{}:f> · {}{removed}\n{reason}",
                    case.created_at,
                    clean_name(&case.moderator_name)
                )
            }
        };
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
                listing.id()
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
    sub: &str,
    options: &[CommandDataOption],
) -> ModResult<Outcome> {
    let required =
        permission(sub).ok_or_else(|| ModError::Invalid("Choose a moderation action.".into()))?;
    if matches!(sub, "purge" | "lock" | "unlock" | "lockdown" | "slowmode") {
        let message = channel_actions::run(ctx, command, sub, options)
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
    let view = match sub {
        "warn" | "timeout" | "untimeout" | "kick" | "ban" | "unban" | "softban" => {
            return Ok(Outcome::Action(
                run_member(ctx, &moderator, sub, options).await?,
            ));
        }
        "note" => {
            let target = moderator.target(ctx, user_arg(sub, options)?, true).await?;
            return Ok(Outcome::Action(
                note(
                    ctx,
                    &moderator,
                    &target,
                    string(options, "text").unwrap_or_default(),
                )
                .await?,
            ));
        }
        "warnings" | "modlogs" => {
            let target = moderator
                .target(ctx, user_arg(sub, options)?, false)
                .await?;
            let listing = if sub == "warnings" {
                Listing::Warnings(target.id)
            } else {
                Listing::History(target.id)
            };
            listing_page(guild, moderator.id(), listing, 0)?
        }
        "moderations" => listing_page(guild, moderator.id(), Listing::Timed, 0)?,
        "case" | "reason" | "unwarn" | "duration" => {
            let case = case_for(guild, case_id(options)?)?;
            let target = moderator
                .target(ctx, UserId::new(case.target_id), false)
                .await?;
            match sub {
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
                "duration" => {
                    let case = change_duration(
                        ctx,
                        &case,
                        string(options, "duration").unwrap_or_default(),
                        &moderator,
                        &target,
                    )
                    .await?;
                    let duration = case.duration_secs.map(duration_words).unwrap_or_default();
                    reply(format!("Updated case #{} to {duration}.", case.id))
                }
                _ => reply("").embed(case_embed(&case)),
            }
        }
        _ => return Err(ModError::Invalid("Choose a moderation action.".into())),
    };
    Ok(Outcome::View(view))
}

pub async fn on_command(ctx: &Context, command: &CommandInteraction) {
    if !control::on("VIZIER_MOD", false) {
        let _ = command.create_response(&ctx.http, ephemeral(OFF)).await;
        return;
    }
    let Some(guild) = command.guild_id else {
        let _ = command
            .create_response(&ctx.http, ephemeral("Use this command in the server."))
            .await;
        return;
    };
    let Some(sub) = command.data.options.first() else {
        return;
    };
    let CommandDataOptionValue::SubCommand(options) = &sub.value else {
        return;
    };
    let sub = sub.name.as_str();
    if let Err(error) = command.defer_ephemeral(&ctx.http).await {
        tracing::warn!(%error, "mod: could not acknowledge the command");
        return;
    }
    let _mutation = if matches!(
        sub,
        "warnings" | "moderations" | "case" | "modlogs" | "purge" | "slowmode"
    ) {
        None
    } else {
        Some(MUTATIONS.lock().await)
    };

    let result = match db() {
        Ok(_) => execute(ctx, command, guild, sub, options).await,
        Err(error) => Err(error),
    };
    let (response, warning) = match result {
        Ok(Outcome::View(response)) => (response, None),
        Ok(Outcome::Action(case)) => {
            public_line(ctx, command.channel_id, &case).await;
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
        ("moderations", 0) => Listing::Timed,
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
    if let Listing::Warnings(user) | Listing::History(user) = listing {
        moderator.target(ctx, user, false).await?;
    }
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

async fn finish_ban(ctx: &Context, draft: &NewCase) -> ModResult<Case> {
    let case = db()?.lock().record_pending_ban(draft)?;
    post_log(ctx, &case).await;
    Ok(case)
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
                remove_ban(
                    ctx,
                    guild,
                    user,
                    &audit_reason(&draft.moderator_name, &draft.reason),
                )
                .await?;
            }
        }
        None if draft.kind == Kind::Softban && applied => {}
        _ => {
            db()?.lock().clear_pending_ban(guild_id, target_id)?;
            return Ok(());
        }
    }
    finish_ban(ctx, &draft).await?;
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
    match tracked_ban(ctx, &state).await? {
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
            remove_ban(
                ctx,
                GuildId::new(state.guild_id),
                UserId::new(state.target_id),
                &reason,
            )
            .await?;
        }
        // The previous process can have completed the Discord call before
        // saving the case. Do not issue another unban for a missing ban.
        TrackedBan::Gone => {}
    }
    let recorded = db()?.lock().expire_ban(state.id, now, &draft)?;
    if let Some(recorded) = recorded {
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
    fn subcommands_have_expected_permissions_and_discord_limits() {
        let expected = [
            ("warn", Permissions::MODERATE_MEMBERS),
            ("warnings", Permissions::MODERATE_MEMBERS),
            ("unwarn", Permissions::MODERATE_MEMBERS),
            ("timeout", Permissions::MODERATE_MEMBERS),
            ("untimeout", Permissions::MODERATE_MEMBERS),
            ("kick", Permissions::KICK_MEMBERS),
            ("ban", Permissions::BAN_MEMBERS),
            ("unban", Permissions::BAN_MEMBERS),
            ("softban", Permissions::BAN_MEMBERS),
            ("duration", Permissions::MODERATE_MEMBERS),
            ("moderations", Permissions::MODERATE_MEMBERS),
            ("purge", Permissions::MANAGE_MESSAGES),
            ("lock", Permissions::MANAGE_CHANNELS),
            ("unlock", Permissions::MANAGE_CHANNELS),
            ("lockdown", Permissions::MANAGE_CHANNELS),
            ("slowmode", Permissions::MANAGE_CHANNELS),
            ("case", Permissions::MODERATE_MEMBERS),
            ("reason", Permissions::MODERATE_MEMBERS),
            ("modlogs", Permissions::MODERATE_MEMBERS),
            ("note", Permissions::MODERATE_MEMBERS),
        ];
        let command = serde_json::to_value(builder()).unwrap();
        let subs = command["options"].as_array().unwrap();
        assert_eq!(command["name"], "mod");
        assert_eq!(command["contexts"], serde_json::json!([0]));
        assert_eq!(
            command["default_member_permissions"],
            Permissions::MODERATE_MEMBERS.bits().to_string()
        );
        assert_eq!(subs.len(), expected.len());
        assert!(subs.len() <= 25);
        fn valid_descriptions(command: &serde_json::Value) {
            let description = command["description"].as_str().unwrap();
            assert!((1..=100).contains(&description.chars().count()));
            if let Some(options) = command["options"].as_array() {
                options.iter().for_each(valid_descriptions);
            }
        }
        valid_descriptions(&command);
        for (name, required) in expected {
            assert_eq!(permission(name), Some(required));
            assert!(subs.iter().any(|sub| sub["name"] == name));
        }
        assert_eq!(permission("unknown"), None);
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
