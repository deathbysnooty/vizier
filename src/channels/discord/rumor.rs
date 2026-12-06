//! Anonymous, made-up rumors and their guessing game.

mod text;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use chrono::Utc;
use serenity::all::{
    ButtonStyle, ChannelId, ChannelType, CommandDataOptionValue, CommandInteraction,
    CommandOptionType, ComponentInteraction, ComponentInteractionDataKind, Context,
    CreateActionRow, CreateAllowedMentions, CreateButton, CreateCommand, CreateCommandOption,
    CreateEmbed, CreateInputText, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateMessage, CreateModal, CreateSelectMenu, CreateSelectMenuKind, EditInteractionResponse,
    EditMessage, GuildChannel, GuildId, HttpError, InputTextStyle, InteractionContext,
    MessageFlags, MessageId, ModalInteraction, PartialChannel, PermissionOverwriteType,
    Permissions, ReactionType, UserId,
};

use super::rumor_store::{self as store, GuessOutcome, Rumor, SubmissionAttempt, TakeDownOutcome};
use super::{control, roast, weekly};
use crate::storage::VizierStorage;

const CHANNEL: u64 = 1_578_949_318_780_387_378;
const ANNOUNCE_CHANNEL: u64 = 1_516_492_867_642_593_443;
const LOG_CHANNEL: u64 = 1_527_320_955_763_036_180;
const MODAL: &str = "rumor:submit:";
const GUESS: &str = "rumor:guess";
const TAKE_DOWN: &str = "rumor:take-down";
const PICK: &str = "rumor:pick:";
const FIELD: &str = "rumor-text";
const TRUTH: &str = "✅";
const CAP: &str = "🧢";
const NO_GUESSES: &str = "🕵️ You're out of guesses for this rumor.";
const OWN_RUMOR: &str = "🕵️ You can't guess on your own rumor.";
const GUESSING_CLOSED: &str = "🕵️ Someone already caught the author. Guessing is closed.";
const NO_RUMOR: &str = "🗑️ This rumor isn't available anymore.";
const SAFE_CORNER: &str = "🤫 `/rumor` is off in Safe Corner.";
const UNAVAILABLE: &str = "⚠️ `/rumor` is unavailable right now. Try again in a bit.";
const NOT_A_MEMBER: &str = "👤 Pick a member of this server.";
const LOG_UNAVAILABLE: &str =
    "⚠️ I couldn't write to the private rumor log. Your rumor wasn't posted.";
const POST_FAILED: &str = "⚠️ I couldn't finish posting your rumor. Try again in a bit.";

struct Rooms {
    post: ChannelId,
    announce: ChannelId,
    log: ChannelId,
}

impl Rooms {
    async fn resolve(ctx: &Context, guild: GuildId) -> Result<Self, &'static str> {
        let channel =
            |id: Option<u64>, default| nonzero_id(id.unwrap_or(default)).map(ChannelId::new);
        let post = channel(control::id("VIZIER_RUMOR_CHANNEL"), CHANNEL).ok_or(POST_FAILED)?;
        let announce = channel(
            control::id("VIZIER_RUMOR_ANNOUNCE_CHANNEL"),
            ANNOUNCE_CHANNEL,
        )
        .ok_or(POST_FAILED)?;
        let log =
            channel(control::id("VIZIER_RUMOR_LOG_CHANNEL"), LOG_CHANNEL).ok_or(LOG_UNAVAILABLE)?;
        if log == post || log == announce {
            return Err(LOG_UNAVAILABLE);
        }
        let (post_safe, announce_safe, log_private) = tokio::join!(
            safe_corner(ctx, guild, post, None),
            safe_corner(ctx, guild, announce, None),
            private_log(ctx, guild, log),
        );
        if post_safe? || announce_safe? {
            return Err(SAFE_CORNER);
        }
        if !log_private {
            return Err(LOG_UNAVAILABLE);
        }
        Ok(Self {
            post,
            announce,
            log,
        })
    }
}

fn nonzero_id(value: u64) -> Option<u64> {
    (value != 0).then_some(value)
}

fn parse_id(value: &str) -> Option<u64> {
    nonzero_id(value.parse().ok()?)
}

fn submission_target(ids: &str, actor: u64) -> Result<Option<u64>, &'static str> {
    let (author, target) = ids.split_once(':').ok_or(UNAVAILABLE)?;
    if parse_id(author) != Some(actor) {
        return Err(UNAVAILABLE);
    }
    if target.is_empty() {
        Ok(None)
    } else {
        parse_id(target).map(Some).ok_or(NOT_A_MEMBER)
    }
}

fn is_thread(kind: ChannelType) -> bool {
    matches!(
        kind,
        ChannelType::NewsThread | ChannelType::PublicThread | ChannelType::PrivateThread
    )
}

async fn guild_channel(ctx: &Context, guild: GuildId, id: ChannelId) -> Option<GuildChannel> {
    let cached = ctx.cache.guild(guild).and_then(|guild| {
        guild
            .channels
            .get(&id)
            .or_else(|| guild.threads.iter().find(|channel| channel.id == id))
            .cloned()
    });
    match cached {
        Some(channel) => Some(channel),
        None => live_guild_channel(ctx, guild, id).await,
    }
}

async fn live_guild_channel(ctx: &Context, guild: GuildId, id: ChannelId) -> Option<GuildChannel> {
    ctx.http
        .get_channel(id)
        .await
        .ok()?
        .guild()
        .filter(|channel| channel.guild_id == guild)
}

async fn safe_corner(
    ctx: &Context,
    guild: GuildId,
    id: ChannelId,
    interaction_channel: Option<&PartialChannel>,
) -> Result<bool, &'static str> {
    let partial = interaction_channel.and_then(|channel| {
        let name = channel.name.as_deref()?;
        (!is_thread(channel.kind) || channel.parent_id.is_some()).then_some((
            name,
            channel.kind,
            channel.parent_id,
        ))
    });
    if weekly::is_safe_corner(
        id.get(),
        interaction_channel
            .and_then(|c| c.name.as_deref())
            .unwrap_or_default(),
    ) {
        return Ok(true);
    }
    let full;
    let (name, kind, parent) = if let Some(channel) = partial {
        channel
    } else {
        full = guild_channel(ctx, guild, id).await.ok_or(UNAVAILABLE)?;
        (full.name.as_str(), full.kind, full.parent_id)
    };
    if weekly::is_safe_corner(id.get(), name) {
        return Ok(true);
    }
    if !is_thread(kind) {
        return Ok(false);
    }
    let parent = parent.ok_or(UNAVAILABLE)?;
    if weekly::is_safe_corner(parent.get(), "") {
        return Ok(true);
    }
    let parent = guild_channel(ctx, guild, parent).await.ok_or(UNAVAILABLE)?;
    Ok(weekly::is_safe_corner(parent.id.get(), &parent.name))
}

async fn private_log(ctx: &Context, guild: GuildId, id: ChannelId) -> bool {
    let Some(mut channel) = live_guild_channel(ctx, guild, id).await else {
        return false;
    };
    if weekly::is_safe_corner(channel.id.get(), &channel.name) {
        return false;
    }
    if is_thread(channel.kind) {
        let Some(parent) = channel.parent_id else {
            return false;
        };
        let Some(parent) = live_guild_channel(ctx, guild, parent).await else {
            return false;
        };
        channel = parent;
    }
    !weekly::is_safe_corner(channel.id.get(), &channel.name)
        && channel.permission_overwrites.iter().any(|overwrite| {
            matches!(overwrite.kind, PermissionOverwriteType::Role(role) if role.get() == guild.get())
                && overwrite.deny.contains(Permissions::VIEW_CHANNEL)
                && !overwrite.allow.contains(Permissions::VIEW_CHANNEL)
        })
}

async fn off_reason(storage: &Arc<VizierStorage>, agent_id: &str) -> Option<&'static str> {
    if !control::on("VIZIER_RUMOR", true) {
        Some("🤫 `/rumor` is switched off right now.")
    } else if super::is_paused(storage, agent_id).await {
        Some("⏸️ The bot is paused right now.")
    } else {
        None
    }
}

fn check_target(target: u64, bot: bool) -> Result<(), &'static str> {
    if bot {
        return Err("🤖 Pick a person, please. Bots are out of this one.");
    }
    if roast::optouts().contains(&target) {
        return Err("🛑 That member has opted out with `/noroast`.");
    }
    let db = store::db().ok_or(UNAVAILABLE)?;
    match store::opted_out(&db.lock(), target) {
        Ok(true) => Err("🛑 That member has opted out with `/rumoroptout`."),
        Ok(false) => Ok(()),
        Err(error) => {
            tracing::warn!(%error, "rumor: couldn't check the opt-out");
            Err(UNAVAILABLE)
        }
    }
}

fn whisper(content: impl Into<String>) -> CreateInteractionResponseMessage {
    CreateInteractionResponseMessage::new()
        .content(content)
        .ephemeral(true)
        .allowed_mentions(CreateAllowedMentions::new())
}

fn whisper_edit(content: impl Into<String>) -> EditInteractionResponse {
    EditInteractionResponse::new()
        .content(content)
        .allowed_mentions(CreateAllowedMentions::new())
}

fn message(content: impl Into<String>) -> CreateMessage {
    CreateMessage::new()
        .content(content)
        .flags(MessageFlags::SUPPRESS_EMBEDS)
        .allowed_mentions(CreateAllowedMentions::new())
}

fn message_edit(content: impl Into<String>) -> EditMessage {
    EditMessage::new()
        .content(content)
        .suppress_embeds(true)
        .allowed_mentions(CreateAllowedMentions::new())
}

// Keep audit details out of message content, which quote and history features can copy.
fn log_message(content: String) -> CreateMessage {
    CreateMessage::new()
        .embed(CreateEmbed::new().description(content))
        .allowed_mentions(CreateAllowedMentions::new())
}

fn log_edit(content: String) -> EditMessage {
    EditMessage::new()
        .embed(CreateEmbed::new().description(content))
        .allowed_mentions(CreateAllowedMentions::new())
}

pub(super) fn command_builder() -> CreateCommand {
    CreateCommand::new("rumor")
        .description("Post a made-up rumor anonymously, with an optional member tag")
        .add_option(CreateCommandOption::new(
            CommandOptionType::User,
            "member",
            "Who the rumor is about, if anyone",
        ))
        .contexts(vec![InteractionContext::Guild])
}

pub(super) fn optout_command_builder() -> CreateCommand {
    CreateCommand::new("rumoroptout")
        .description("Block new /rumor tags for you. Run it again to allow them.")
        .contexts(vec![InteractionContext::Guild])
}

pub(super) async fn optout_command(ctx: &Context, command: &CommandInteraction) {
    let reply = toggle_optout(command.user.id.get());
    if let Err(error) = command
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Message(whisper(reply)),
        )
        .await
    {
        tracing::warn!(%error, "rumor: couldn't reply to the opt-out privately");
    }
}

fn toggle_optout(user_id: u64) -> &'static str {
    const ERROR: &str = "⚠️ I couldn't update your rumor opt-out. Try again in a bit.";
    let Some(db) = store::db() else {
        return ERROR;
    };
    match store::toggle_optout(&mut db.lock(), user_id) {
        Ok(true) => {
            "🛑 You've opted out of new `/rumor` tags. Run `/rumoroptout` again to opt back in."
        }
        Ok(false) if roast::optouts().contains(&user_id) => {
            "🤫 You turned off `/rumoroptout`. Your `/noroast` preference still blocks rumor tags."
        }
        Ok(false) => "🤫 You're back in. New `/rumor` posts can tag you again.",
        Err(error) => {
            tracing::warn!(%error, "rumor: couldn't update the opt-out");
            ERROR
        }
    }
}

pub(super) async fn command(
    ctx: &Context,
    command: &CommandInteraction,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
) {
    let response = match submission_form(ctx, command, storage, agent_id).await {
        Ok(modal) => CreateInteractionResponse::Modal(modal),
        Err(text) => CreateInteractionResponse::Message(whisper(text)),
    };
    if let Err(error) = command.create_response(&ctx.http, response).await {
        tracing::warn!(%error, "rumor: could not open the form");
    }
}

async fn submission_form(
    ctx: &Context,
    command: &CommandInteraction,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
) -> Result<CreateModal, &'static str> {
    let guild = command.guild_id.ok_or("👤 Use `/rumor` in a server.")?;
    if let Some(reason) = off_reason(storage, agent_id).await {
        return Err(reason);
    }
    let source = safe_corner(ctx, guild, command.channel_id, command.channel.as_ref());
    if tokio::time::timeout(Duration::from_secs(2), source)
        .await
        .map_err(|_| UNAVAILABLE)??
    {
        return Err(SAFE_CORNER);
    }
    if store::db().is_none() {
        return Err(UNAVAILABLE);
    }
    let target = if let Some(option) = command.data.options.iter().find(|o| o.name == "member") {
        let CommandDataOptionValue::User(target) = option.value else {
            return Err(NOT_A_MEMBER);
        };
        let resolved = &command.data.resolved;
        let user = resolved.users.get(&target).ok_or(NOT_A_MEMBER)?;
        check_target(target.get(), user.bot)?;
        if target != command.user.id && !resolved.members.contains_key(&target) {
            return Err(NOT_A_MEMBER);
        }
        Some(target.get())
    } else {
        None
    };
    Ok(rumor_modal(command.user.id.get(), target))
}

fn rumor_modal(author: u64, target: Option<u64>) -> CreateModal {
    let target = target.map_or_else(String::new, |id| id.to_string());
    CreateModal::new(format!("{MODAL}{author}:{target}"), "🤫 Make up a rumor").components(vec![
        CreateActionRow::InputText(
            CreateInputText::new(
                InputTextStyle::Paragraph,
                "Anyone can guess and catch you!",
                FIELD,
            )
            .placeholder("Write something silly and 100% made up.")
            .max_length(text::MAX_LENGTH)
            .required(true),
        ),
    ])
}

pub(super) async fn handle_modal(
    ctx: &Context,
    modal: &ModalInteraction,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
) -> bool {
    let Some(ids) = modal.data.custom_id.strip_prefix(MODAL) else {
        return false;
    };
    if modal.defer_ephemeral(&ctx.http).await.is_err() {
        return true;
    }
    let result = submit(ctx, modal, ids, storage, agent_id).await;
    let reply = match result {
        Ok(link) => format!("🤫 Your rumor is up! [See the post]({link})"),
        Err(reason) => reason,
    };
    if let Err(error) = modal.edit_response(&ctx.http, whisper_edit(reply)).await {
        tracing::warn!(%error, "rumor: could not answer the form privately");
    }
    true
}

async fn submit(
    ctx: &Context,
    modal: &ModalInteraction,
    ids: &str,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
) -> Result<String, String> {
    let guild = modal.guild_id.ok_or("👤 Use `/rumor` in a server.")?;
    let author = modal.user.id.get();
    let target = submission_target(ids, author)?;
    if let Some(reason) = off_reason(storage, agent_id).await {
        return Err(reason.into());
    }
    if safe_corner(ctx, guild, modal.channel_id, modal.channel.as_ref()).await? {
        return Err(SAFE_CORNER.into());
    }
    let text = text::clean(&super::confess::field(modal, FIELD))?;
    let cooldown = (control::number("VIZIER_RUMOR_COOLDOWN_MINS", 10).min(1440) * 60) as i64;
    let reservation = match store::reserve_submission(author, Utc::now().timestamp(), cooldown) {
        Ok(SubmissionAttempt::Ready(reservation)) => reservation,
        Ok(SubmissionAttempt::InProgress) => {
            return Err("⏳ You're already posting a rumor.".into());
        }
        Ok(SubmissionAttempt::Cooldown(seconds)) => {
            return Err(format!(
                "⏳ Wait {}m {}s before posting another rumor.",
                seconds / 60,
                seconds % 60
            ));
        }
        Ok(SubmissionAttempt::Unavailable) => return Err(UNAVAILABLE.into()),
        Err(error) => {
            tracing::warn!(%error, "rumor: couldn't check the cooldown");
            return Err(UNAVAILABLE.into());
        }
    };
    let check_member = async {
        if let Some(target) = target {
            let member = match ctx.http.get_member(guild, UserId::new(target)).await {
                Ok(member) => member,
                Err(error) if discord_code(&error) == Some(10007) => return Err(NOT_A_MEMBER),
                Err(error) => {
                    tracing::warn!(%error, "rumor: couldn't check the target's membership");
                    return Err(UNAVAILABLE);
                }
            };
            check_target(target, member.user.bot)?;
        }
        Ok(())
    };
    let (rooms, member) = tokio::join!(Rooms::resolve(ctx, guild), check_member);
    member?;
    let rooms = rooms?;
    if let Some(reason) = off_reason(storage, agent_id).await {
        return Err(reason.into());
    }

    let log = rooms
        .log
        .send_message(
            &ctx.http,
            log_message(log_text(author, target, &text, None)),
        )
        .await
        .map_err(|error| {
            tracing::warn!(%error, "rumor: could not write the private log before posting");
            LOG_UNAVAILABLE
        })?;
    // Preferences can change while the Discord requests are in flight.
    if let Some(target) = target {
        if let Err(reason) = check_target(target, false) {
            undo_message(ctx, rooms.log, log.id).await;
            return Err(reason.into());
        }
    }
    let post = match rooms
        .post
        .send_message(
            &ctx.http,
            message(post_text(target, &text, None)).components(vec![buttons(false)])
                // The one ping: the tagged member, who has not opted out (checked above).
                .allowed_mentions(CreateAllowedMentions::new().users(target.map(UserId::new))),
        )
        .await
    {
        Ok(post) => post,
        Err(error) => {
            tracing::warn!(%error, "rumor: could not send the public post");
            undo_message(ctx, rooms.log, log.id).await;
            return Err(POST_FAILED.into());
        }
    };
    let link = post.id.link(rooms.post, Some(guild));
    let mut announcement = None;
    let complete = async {
        rooms
            .log
            .edit_message(
                &ctx.http,
                log.id,
                log_edit(log_text(author, target, &text, Some(&link))),
            )
            .await
            .context("could not put the post link in the log")?;
        let (truth, cap) = tokio::join!(
            post.react(&ctx.http, ReactionType::Unicode(TRUTH.into())),
            post.react(&ctx.http, ReactionType::Unicode(CAP.into())),
        );
        truth.and(cap).context("could not add the reactions")?;
        announcement = Some(
            rooms
                .announce
                .send_message(
                    &ctx.http,
                    message(format!("🤫 A new rumor has dropped! {link}")),
                )
                .await
                .context("could not send the announcement")?
                .id,
        );
        reservation
            .record(&Rumor {
                guild_id: guild.get(),
                author_id: author,
                target_id: target,
                text,
                post_channel_id: rooms.post.get(),
                post_message_id: post.id.get(),
                announce_channel_id: rooms.announce.get(),
                announce_message_id: announcement.map(MessageId::get),
                log_channel_id: rooms.log.get(),
                log_message_id: log.id.get(),
                created_ts: Utc::now().timestamp(),
                winner_id: None,
            })
            .context("could not save the rumor")
    }
    .await;
    if let Err(error) = complete {
        tracing::warn!(%error, "rumor: rolling back an incomplete post");
        if let Some(id) = announcement {
            undo_message(ctx, rooms.announce, id).await;
        }
        if undo_message(ctx, rooms.post, post.id).await {
            undo_message(ctx, rooms.log, log.id).await;
        }
        return Err(POST_FAILED.into());
    }
    Ok(link)
}

fn post_text(target: Option<u64>, text: &str, caught: Option<(u64, u64)>) -> String {
    let about = target.map_or_else(String::new, |target| format!(" about <@{target}>"));
    let mut post = format!(
        "🤫 **Rumor has it…**{about}\n“{text}”\n\n*100% made up!* React {TRUTH} for truth or {CAP} for cap."
    );
    if let Some((winner, author)) = caught {
        post.push_str(&format!(
            "\n\n🕵️ <@{winner}> caught them! <@{author}> wrote this rumor."
        ));
    }
    post
}

fn log_target(target: Option<u64>) -> String {
    target.map_or_else(
        || "(no one tagged)".into(),
        |target| format!("about <@{target}>"),
    )
}

fn log_text(author: u64, target: Option<u64>, text: &str, link: Option<&str>) -> String {
    let status = link.map_or_else(
        || "⏳ Waiting for the rumor post.".into(),
        |link| format!("<{link}>"),
    );
    format!(
        "🤫 Rumor by <@{author}> {}\n“{text}”\n{status}",
        log_target(target)
    )
}

fn buttons(caught: bool) -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new(GUESS)
            .label("Guess who")
            .emoji(ReactionType::Unicode("🕵️".into()))
            .style(ButtonStyle::Secondary)
            .disabled(caught),
        CreateButton::new(TAKE_DOWN)
            .label("Take it down")
            .emoji(ReactionType::Unicode("🗑️".into()))
            .style(ButtonStyle::Danger),
    ])
}

fn discord_code(error: &serenity::Error) -> Option<isize> {
    match error {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) => {
            Some(response.error.code)
        }
        _ => None,
    }
}

async fn undo_message(ctx: &Context, channel: ChannelId, id: MessageId) -> bool {
    match channel.delete_message(&ctx.http, id).await {
        Ok(()) => true,
        Err(error) if matches!(discord_code(&error), Some(10003 | 10008)) => true,
        Err(error) => {
            tracing::warn!(%channel, %id, %error, "rumor: message could not be removed");
            false
        }
    }
}

pub(super) async fn handle_component(
    ctx: &Context,
    component: &ComponentInteraction,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
) -> bool {
    let custom_id = component.data.custom_id.as_str();
    let pick = custom_id.strip_prefix(PICK);
    if pick.is_none() && !matches!(custom_id, GUESS | TAKE_DOWN) {
        return false;
    }
    if component.defer_ephemeral(&ctx.http).await.is_err() {
        return true;
    }
    let reply = match custom_id {
        TAKE_DOWN => take_down(ctx, component).await,
        _ => match guessing_off_reason(ctx, component, storage, agent_id).await {
            Some(reason) => whisper_edit(reason),
            None if custom_id == GUESS => open_picker(ctx, component).await,
            None => guess(ctx, component, pick.unwrap_or_default()).await,
        },
    };
    if let Err(error) = component.edit_response(&ctx.http, reply).await {
        tracing::warn!(%error, "rumor: could not answer privately");
    }
    true
}

async fn guessing_off_reason(
    ctx: &Context,
    component: &ComponentInteraction,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
) -> Option<&'static str> {
    if let Some(reason) = off_reason(storage, agent_id).await {
        return Some(reason);
    }
    let Some(guild) = component.guild_id else {
        return Some(NO_RUMOR);
    };
    match safe_corner(ctx, guild, component.channel_id, component.channel.as_ref()).await {
        Ok(true) => Some(SAFE_CORNER),
        Ok(false) => None,
        Err(reason) => Some(reason),
    }
}

fn find_rumor(component: &ComponentInteraction, post: u64) -> Result<Rumor, &'static str> {
    let guild = component.guild_id.ok_or(NO_RUMOR)?;
    let db = store::db().ok_or(UNAVAILABLE)?;
    let rumor = store::get(&db.lock(), guild.get(), post).map_err(|error| {
        tracing::warn!(%error, "rumor: couldn't look up the post");
        UNAVAILABLE
    })?;
    rumor
        .filter(|rumor| rumor.post_channel_id == component.channel_id.get())
        .ok_or(NO_RUMOR)
}

async fn open_picker(ctx: &Context, component: &ComponentInteraction) -> EditInteractionResponse {
    let post_id = component.message.id.get();
    let rumor = match find_rumor(component, post_id) {
        Ok(rumor) => rumor,
        Err(reason) => return whisper_edit(reason),
    };
    let actor = component.user.id.get();
    if actor == rumor.author_id {
        return whisper_edit(OWN_RUMOR);
    }
    if let Some(winner) = rumor.winner_id {
        return if winner == actor {
            whisper_edit(reveal(ctx, &rumor, winner).await)
        } else {
            whisper_edit(GUESSING_CLOSED)
        };
    }
    let Some(db) = store::db() else {
        return whisper_edit(UNAVAILABLE);
    };
    let remaining = match store::guesses_left(&db.lock(), &rumor, actor) {
        Ok(0) => return whisper_edit(NO_GUESSES),
        Ok(remaining) => remaining,
        Err(error) => {
            tracing::warn!(%error, "rumor: couldn't look up the remaining guesses");
            return whisper_edit(UNAVAILABLE);
        }
    };
    let picker = CreateSelectMenu::new(
        format!("{PICK}{post_id}:{}", component.id),
        CreateSelectMenuKind::User {
            default_users: None,
        },
    )
    .placeholder("Choose a member")
    .min_values(1)
    .max_values(1);
    let guesses = if remaining == 1 { "guess" } else { "guesses" };
    whisper_edit(format!(
        "🕵️ Who wrote it? You have {remaining} {guesses} left."
    ))
    .components(vec![CreateActionRow::SelectMenu(picker)])
}

async fn guess(
    ctx: &Context,
    component: &ComponentInteraction,
    ids: &str,
) -> EditInteractionResponse {
    let Some((post, picker)) = ids.split_once(':') else {
        return whisper_edit(NO_RUMOR);
    };
    let (Some(post), Some(picker)) = (parse_id(post), parse_id(picker)) else {
        return whisper_edit(NO_RUMOR);
    };
    let ComponentInteractionDataKind::UserSelect { values } = &component.data.kind else {
        return whisper_edit("🕵️ Choose one member to guess.");
    };
    let [guessed] = values.as_slice() else {
        return whisper_edit("🕵️ Choose one member to guess.");
    };
    let rumor = match find_rumor(component, post) {
        Ok(rumor) => rumor,
        Err(reason) => return whisper_edit(reason),
    };
    let Some(db) = store::db() else {
        return whisper_edit(UNAVAILABLE);
    };
    let actor = component.user.id.get();
    let outcome = store::guess(
        &mut db.lock(),
        rumor.guild_id,
        post,
        actor,
        guessed.get(),
        picker,
    );
    let reply = match outcome {
        Ok(GuessOutcome::Correct(rumor)) => reveal(ctx, &rumor, actor).await.into(),
        Ok(GuessOutcome::Wrong { remaining: 0 }) => {
            "🧢 Wrong guess. You're out of guesses for this rumor.".into()
        }
        Ok(GuessOutcome::Exhausted) => NO_GUESSES.into(),
        Ok(GuessOutcome::Wrong { remaining }) => format!(
            "🧢 Wrong guess. You have {remaining} {} left. Press **Guess who** to try again.",
            if remaining == 1 { "guess" } else { "guesses" }
        ),
        Ok(GuessOutcome::Forbidden) => OWN_RUMOR.into(),
        Ok(GuessOutcome::Revealed) => GUESSING_CLOSED.into(),
        Ok(GuessOutcome::Duplicate) => {
            "🕵️ That guess was already counted. Use **Guess who** for another try.".into()
        }
        Ok(GuessOutcome::Missing) => NO_RUMOR.into(),
        Err(error) => {
            tracing::warn!(%error, "rumor: couldn't save the guess");
            UNAVAILABLE.into()
        }
    };
    whisper_edit(reply)
}

async fn reveal(ctx: &Context, rumor: &Rumor, winner: u64) -> &'static str {
    let guild = GuildId::new(rumor.guild_id);
    let channel = ChannelId::new(rumor.post_channel_id);
    let post = MessageId::new(rumor.post_message_id);
    let log = ChannelId::new(rumor.log_channel_id);
    let link = post.link(channel, Some(guild));
    // Update the audit before disabling the button so the winner can retry either edit.
    if !private_log(ctx, guild, log).await {
        return "🕵️ You got it! I couldn't reach the private log. Press **Guess who** to try revealing it again.";
    }
    let audit = log_text(rumor.author_id, rumor.target_id, &rumor.text, Some(&link));
    if let Err(error) = log
        .edit_message(
            &ctx.http,
            MessageId::new(rumor.log_message_id),
            log_edit(format!("{audit}\n🕵️ <@{winner}> guessed the author.")),
        )
        .await
    {
        tracing::warn!(%error, %post, "rumor: couldn't log the correct guess");
        return "🕵️ You got it! I couldn't update the log. Press **Guess who** to try revealing it again.";
    }
    match channel
        .edit_message(
            &ctx.http,
            post,
            message_edit(post_text(
                rumor.target_id,
                &rumor.text,
                Some((winner, rumor.author_id)),
            ))
            .components(vec![buttons(true)]),
        )
        .await
    {
        Ok(_) => "🕵️ You caught them! The post now shows who wrote it.",
        Err(error) if matches!(discord_code(&error), Some(10003 | 10008)) => NO_RUMOR,
        Err(error) => {
            tracing::warn!(%error, %post, "rumor: couldn't reveal the author on the post");
            "🕵️ You got it! I couldn't update the post. Press **Guess who** to try the reveal again."
        }
    }
}

async fn take_down(ctx: &Context, component: &ComponentInteraction) -> EditInteractionResponse {
    let post = component.message.id;
    let rumor = match find_rumor(component, post.get()) {
        Ok(rumor) => rumor,
        Err(reason) => return whisper_edit(reason),
    };
    let guild = GuildId::new(rumor.guild_id);
    let actor = component.user.id.get();
    let is_staff = if Some(actor) == rumor.target_id {
        false
    } else if let Some(member) = component.member.as_ref() {
        super::admin_ids().contains(&actor)
            || super::tempvc::is_staff(ctx, guild, member)
            || super::house::is_mod(ctx, guild, member).await
    } else {
        false
    };
    let Some(db) = store::db() else {
        return whisper_edit(UNAVAILABLE);
    };
    let claim = store::claim_take_down(&mut db.lock(), guild.get(), post.get(), actor, is_staff);
    let rumor = match claim {
        Ok(TakeDownOutcome::Claimed(rumor)) => rumor,
        Ok(TakeDownOutcome::Missing) => return whisper_edit(NO_RUMOR),
        Ok(TakeDownOutcome::Forbidden) => {
            return whisper_edit(if rumor.target_id.is_some() {
                "🛑 Only the member named in the rumor or staff can take it down."
            } else {
                "🛑 Only staff can take down an untagged rumor."
            });
        }
        Ok(TakeDownOutcome::InProgress) => {
            return whisper_edit("⏳ This rumor is already being taken down.");
        }
        Err(error) => {
            tracing::warn!(%error, %post, "rumor: could not start the takedown");
            return whisper_edit(UNAVAILABLE);
        }
    };
    let channel = ChannelId::new(rumor.post_channel_id);
    // Delete the announcement first so the button remains available if a deletion fails.
    let announcement_removed = match rumor.announce_message_id {
        Some(id) => {
            undo_message(
                ctx,
                ChannelId::new(rumor.announce_channel_id),
                MessageId::new(id),
            )
            .await
        }
        None => true,
    };
    let removed = announcement_removed && undo_message(ctx, channel, post).await;
    if let Err(error) = store::finish_take_down(&db.lock(), guild.get(), post.get(), removed) {
        tracing::warn!(%error, %post, "rumor: could not save the takedown outcome");
    }
    if !removed {
        return whisper_edit("⚠️ I couldn't take the rumor down. Try again in a bit.");
    }
    let link = post.link(channel, Some(guild));
    let log = ChannelId::new(rumor.log_channel_id);
    if !private_log(ctx, guild, log).await {
        tracing::warn!(%post, "rumor: the private log is unavailable for the takedown");
        return whisper_edit(
            "🗑️ Rumor and announcement removed. I couldn't write to the private log.",
        );
    }
    let audit = log_message(format!(
        "🗑️ <@{actor}> took down the rumor {}. <{link}>",
        log_target(rumor.target_id)
    ));
    if let Err(error) = log.send_message(&ctx.http, audit).await {
        tracing::warn!(%error, %post, "rumor: couldn't log the takedown");
        return whisper_edit(
            "🗑️ Rumor and announcement removed. I couldn't write to the private log.",
        );
    }
    whisper_edit("🗑️ Rumor and announcement removed.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_member_option_can_be_left_empty_and_the_modal_warns_about_guesses() {
        let command = serde_json::to_value(command_builder()).unwrap();
        assert_eq!(command["options"][0]["name"], "member");
        assert_ne!(command["options"][0]["required"], true);

        for target in [None, Some(10)] {
            let modal = serde_json::to_value(rumor_modal(11, target)).unwrap();
            let ids = modal["custom_id"]
                .as_str()
                .unwrap()
                .strip_prefix(MODAL)
                .unwrap();
            assert_eq!(submission_target(ids, 11), Ok(target));
            assert!(submission_target(ids, 12).is_err());
            let label = modal["components"][0]["components"][0]["label"]
                .as_str()
                .unwrap();
            assert!(label.starts_with("Anyone can guess") && label.chars().count() <= 45);
        }
        assert!(submission_target("11:0", 11).is_err());
        assert!(submission_target("11:bogus", 11).is_err());
    }

    #[test]
    fn public_post_starts_anonymous_and_names_the_author_only_after_a_catch() {
        let anonymous = post_text(Some(10), "ate six pizzas", None);
        assert!(anonymous.contains("<@10>") && anonymous.contains("100% made up"));
        assert!(anonymous.contains("✅ for truth") && anonymous.contains("🧢 for cap"));
        assert!(!anonymous.contains("<@11>"));
        let caught = post_text(Some(10), "ate six pizzas", Some((12, 11)));
        assert!(caught.starts_with(&anonymous));
        assert!(caught.contains("<@12> caught them! <@11> wrote this rumor."));
        for public in [
            serde_json::to_value(message(anonymous)).unwrap(),
            serde_json::to_value(message_edit(caught)).unwrap(),
        ] {
            assert_eq!(public["allowed_mentions"]["parse"], serde_json::json!([]));
        }
        let components = serde_json::to_value(buttons(true)).unwrap();
        assert_eq!(components["components"][0]["disabled"], true);
        assert_eq!(components["components"][1]["disabled"], false);
    }

    #[test]
    fn untagged_posts_have_the_guess_button_and_the_log_says_no_one_was_tagged() {
        let rumor = "ate six pizzas";
        let post = message(post_text(None, rumor, None)).components(vec![buttons(false)]);
        let post = serde_json::to_value(post).unwrap();
        let content = post["content"].as_str().unwrap();
        assert!(content.starts_with("🤫 **Rumor has it…**\n"));
        assert!(!content.contains("<@"));
        let guess_button = &post["components"][0]["components"][0];
        assert_eq!(guess_button["label"], "Guess who");
        assert_eq!(guess_button["disabled"], false);
        assert!(log_text(11, None, rumor, None).contains("no one tagged"));
    }

    #[test]
    fn audit_details_stay_in_the_embed_and_never_ping() {
        let link = "https://discord.com/channels/42/17/23";
        let details = log_text(11, Some(10), "ate six pizzas", Some(link));
        for audit in [
            serde_json::to_value(log_message(details.clone())).unwrap(),
            serde_json::to_value(log_edit(details.clone())).unwrap(),
        ] {
            assert!(audit["content"].as_str().unwrap_or_default().is_empty());
            assert_eq!(audit["allowed_mentions"]["parse"], serde_json::json!([]));
            let description = audit["embeds"][0]["description"].as_str().unwrap();
            for detail in ["<@11>", "<@10>", "ate six pizzas", link] {
                assert!(description.contains(detail), "{description}");
            }
        }
    }
}
