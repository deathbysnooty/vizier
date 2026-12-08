//! Secret Santa's sign-up card, drawing assignments, and Christmas deliveries.
//!
//! A draw is one shuffled cycle. Discord deliveries are claimed in SQLite
//! before sending, so a restart can finish the remaining work without sending
//! the same DM or gallery post twice.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone, Utc};
use futures::stream::{self, StreamExt, TryStreamExt};
use rand::seq::SliceRandom;
use serde::Serialize;
use serenity::all::{
    ActionRowComponent, Channel, ChannelId, ComponentInteraction, ComponentInteractionDataKind,
    Context, CreateActionRow, CreateAllowedMentions, CreateAttachment, CreateButton, CreateEmbed,
    CreateInputText, CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage,
    CreateModal, CreateSelectMenu, CreateSelectMenuKind, EditInteractionResponse, EditMessage,
    Error as DiscordError, GuildId, InputTextStyle, MessageFlags, MessageId, ModalInteraction,
    UserId,
};
use serenity::http::{ErrorResponse, HttpError};
use tokio::sync::Mutex;

use super::santa_store::{self as store, NAMES_STARTED, Pair, Post, REVEAL_STARTED, Store};
use super::{awards, awards_card, control};
use crate::{Result, error::VizierError};

pub const SIGNUP_DEFAULT: &str = "2026-12-14 23:59";
pub const DUE_DEFAULT: &str = "2026-12-23 23:59";
pub const REVEAL_DEFAULT: &str = "2026-12-25 10:00";
pub const NAMES_DEFAULT: &str = "2026-12-26 10:00";

const IST_SECONDS: i32 = 19_800;
const DATE_FORMAT: &str = "%Y-%m-%d %H:%M";
const NUDGE_LEAD: i64 = 48 * 60 * 60;
const POST_ATTEMPT: &str = "signup-post";
const SIGNUPS_CLOSED: &str = "signup-closed";
const NUDGE_REQUESTED: &str = "nudge-requested";
const REVEAL_DONE: &str = "reveal-done";
const NAMES_DONE: &str = "names-done";
const ID_IN: &str = "santa:in";
const ID_OUT: &str = "santa:out";
const ID_TASK: &str = "santa:task";
const ID_TASK_PICK: &str = "santa:task-pick";
const ID_TASK_PAGE: &str = "santa:task-page:";
const ID_GIFT: &str = "santa:gift";
const ID_GUESS: &str = "santa:guess";
const ID_PICK: &str = "santa:pick";
const ID_LIKES: &str = "santa:likes:";
const FILE: &str = "gift.png";
const CLOSED: &str = "Sign-ups are closed.";
const UNAVAILABLE: &str = "Secret Santa is unavailable right now. Please tell a mod.";

static ACTION: Mutex<()> = Mutex::const_new(());
static DELIVERY: Mutex<()> = Mutex::const_new(());
static CARD_EDIT: Mutex<()> = Mutex::const_new(());
static EDIT_QUEUED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub enabled: bool,
    pub channel: Option<u64>,
    pub signup_closes: i64,
    pub gifts_due: i64,
    pub reveal: i64,
    pub names_out: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Off,
    Signups,
    AwaitingDraw,
    Drawing,
    GiftsDue,
    Revealed,
    NamesOut,
}

impl Settings {
    pub fn phase(
        &self,
        now: i64,
        has_pairs: bool,
        reveal_started: bool,
        names_started: bool,
    ) -> Phase {
        if !self.enabled {
            Phase::Off
        } else if names_started {
            Phase::NamesOut
        } else if !has_pairs {
            if now < self.signup_closes {
                Phase::Signups
            } else {
                Phase::AwaitingDraw
            }
        } else if reveal_started || now >= self.reveal {
            Phase::Revealed
        } else if now >= self.gifts_due {
            Phase::GiftsDue
        } else {
            Phase::Drawing
        }
    }
}

/// India has a fixed UTC+05:30 offset on all the event dates.
fn parse_date(text: &str) -> Option<i64> {
    let text = text.trim();
    let text = text.strip_suffix(" IST").unwrap_or(text);
    let local = NaiveDateTime::parse_from_str(text, DATE_FORMAT).ok()?;
    FixedOffset::east_opt(IST_SECONDS)?
        .from_local_datetime(&local)
        .single()
        .map(|dt| dt.timestamp())
}

pub fn date(ts: i64) -> String {
    DateTime::from_timestamp(ts + i64::from(IST_SECONDS), 0)
        .map(|dt| dt.format("%d %b %Y at %H:%M IST").to_string())
        .unwrap_or_default()
}

fn date_setting(value: Option<String>, default: &str, label: &str) -> Result<i64> {
    parse_date(value.as_deref().unwrap_or(default)).ok_or_else(|| {
        VizierError(format!(
            "Set {label} to a date like {default} (India time)."
        ))
    })
}

pub fn settings() -> Result<Settings> {
    let config = Settings {
        enabled: control::on("VIZIER_SANTA", false),
        channel: control::id("VIZIER_SANTA_CHANNEL").filter(|id| *id != 0),
        signup_closes: date_setting(
            control::var("VIZIER_SANTA_SIGNUP_CLOSES"),
            SIGNUP_DEFAULT,
            "Sign-ups close",
        )?,
        gifts_due: date_setting(
            control::var("VIZIER_SANTA_GIFTS_DUE"),
            DUE_DEFAULT,
            "Gifts due",
        )?,
        reveal: date_setting(
            control::var("VIZIER_SANTA_REVEAL"),
            REVEAL_DEFAULT,
            "Gift reveal",
        )?,
        names_out: date_setting(
            control::var("VIZIER_SANTA_NAMES_OUT"),
            NAMES_DEFAULT,
            "Names out",
        )?,
    };
    if !(config.signup_closes < config.gifts_due
        && config.gifts_due < config.reveal
        && config.reveal < config.names_out)
    {
        return Err(VizierError(
            "Set the dates in order: sign-ups close, gifts due, reveal, then names out.".into(),
        ));
    }
    Ok(config)
}

fn enabled() -> Result<Settings> {
    let config = settings()?;
    if !config.enabled {
        return Err(VizierError(
            "Switch on Secret Santa in Settings first.".into(),
        ));
    }
    Ok(config)
}

fn db() -> Result<&'static parking_lot::Mutex<Store>> {
    store::db().ok_or_else(|| VizierError(UNAVAILABLE.into()))
}

fn now() -> i64 {
    Utc::now().timestamp()
}

/// The release note only goes out while its sign-up post can still be used.
pub fn signups_are_live() -> bool {
    settings().is_ok_and(|settings| settings.enabled && now() < settings.signup_closes)
        && signup_channel().is_some()
}

pub fn signup_channel() -> Option<u64> {
    db().ok()?
        .lock()
        .post()
        .ok()
        .flatten()
        .map(|post| post.channel_id)
}

fn panel_address() -> Result<String> {
    let address = control::web::panel_url().ok_or_else(|| {
        VizierError(
            "Set the panel's public address (VIZIER_PANEL_URL) so Santas can open their canvas."
                .into(),
        )
    })?;
    if !reqwest::Url::parse(&address).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && address.len() + "/santa/".len() + 43 <= 512
    }) {
        return Err(VizierError(
            "Set a valid public panel address (VIZIER_PANEL_URL).".into(),
        ));
    }
    Ok(address)
}

fn cycle(mut members: Vec<u64>) -> Result<Vec<(u64, u64)>> {
    if members.len() < 3 {
        return Err(VizierError(
            "At least three members need to be in the draw.".into(),
        ));
    }
    members.shuffle(&mut rand::rng());
    Ok(members
        .iter()
        .copied()
        .zip(members.iter().copied().cycle().skip(1))
        .collect())
}

fn discord_reply(error: &DiscordError) -> Option<&ErrorResponse> {
    match error {
        DiscordError::Http(HttpError::UnsuccessfulRequest(response)) => Some(response),
        _ => None,
    }
}

fn discord_failure(error: &DiscordError) -> String {
    match discord_reply(error).map(|response| response.error.code) {
        Some(50007) => "Discord couldn't send this member a DM.".into(),
        Some(code) => format!("Discord rejected the request (code {code})."),
        None => "Discord did not confirm delivery.".into(),
    }
}

fn sign_up_embed(config: &Settings, count: usize, status: &str) -> CreateEmbed {
    CreateEmbed::new().title("🎅 Secret Santa").color(0xb2303f).description(format!(
        concat!(
            "Tell us three things you like when you sign up. After the draw, you'll get one person to make a picture for. ",
            "Use the drawing page on your phone or computer, then open your gift on reveal day. You can guess who made it!\n\n",
            "**Sign-ups close** {}\n**Gifts due** {}\n**Gift reveal** {}\n**Names out** {}\n\n",
            "No house points, just for fun.\n\n**{} in**{}",
        ),
        date(config.signup_closes), date(config.gifts_due), date(config.reveal), date(config.names_out),
        count, status,
    ))
}

fn sign_up_buttons() -> Vec<CreateActionRow> {
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(ID_IN)
            .label("🎅 I'm in")
            .style(serenity::all::ButtonStyle::Success),
        CreateButton::new(ID_OUT)
            .label("I'm out")
            .style(serenity::all::ButtonStyle::Secondary),
    ])]
}

fn button(id: &str, label: &str) -> Vec<CreateActionRow> {
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(id).label(label),
    ])]
}

pub async fn post(ctx: &Context) -> Result<()> {
    let _action = ACTION.lock().await;
    let config = enabled()?;
    panel_address()?;
    if now() >= config.signup_closes {
        return Err(VizierError(CLOSED.into()));
    }
    let db = db()?;
    if db.lock().post()?.is_some() {
        return Err(VizierError(
            "The Secret Santa sign-up is already posted.".into(),
        ));
    }
    let channel = ChannelId::new(
        config
            .channel
            .ok_or_else(|| VizierError("Choose a Secret Santa channel first.".into()))?,
    );
    let Ok(Channel::Guild(room)) = channel.to_channel(ctx).await else {
        return Err(VizierError(
            "I couldn't find that Secret Santa channel in the server.".into(),
        ));
    };
    let count = {
        let store = db.lock();
        let count = store.entrants()?.iter().filter(|entry| !entry.out).count();
        if !store.claim(POST_ATTEMPT, now())? {
            return Err(VizierError("Discord didn't confirm the earlier sign-up post. Check the channel and the bot log.".into()));
        }
        count
    };
    let message = CreateMessage::new()
        .embed(sign_up_embed(&config, count, ""))
        .components(sign_up_buttons())
        .allowed_mentions(CreateAllowedMentions::new());
    match channel.send_message(&ctx.http, message).await {
        Ok(message) => db.lock().set_post(Post {
            channel_id: channel.get(),
            message_id: message.id.get(),
            guild_id: room.guild_id.get(),
        }),
        Err(error) => {
            // A definite rejection can be corrected and attempted again.
            if discord_reply(&error).is_some_and(|reply| reply.status_code.is_client_error()) {
                db.lock().unclaim(POST_ATTEMPT)?;
            }
            Err(VizierError(discord_failure(&error)))
        }
    }
}

/// The post is the guild boundary for the whole exchange.
fn event_post(store: &Store) -> Result<Post> {
    store
        .post()?
        .ok_or_else(|| VizierError("Post the Secret Santa sign-up first.".into()))
}

fn drawing_open(config: &Settings, store: &Store) -> Result<()> {
    if store.claimed(REVEAL_STARTED)? || now() >= config.reveal {
        return Err(VizierError("The gifts have reached reveal time.".into()));
    }
    Ok(())
}

pub async fn draw(ctx: &Context) -> Result<()> {
    let _action = ACTION.lock().await;
    let config = enabled()?;
    panel_address()?;
    if now() < config.signup_closes {
        return Err(VizierError(
            "Wait until sign-ups close to draw names.".into(),
        ));
    }
    let db = db()?;
    let (post, entrants) = {
        let store = db.lock();
        drawing_open(&config, &store)?;
        if store.draw_locked()? {
            return Err(VizierError(
                "The draw is locked because an assignment has already gone out.".into(),
            ));
        }
        (event_post(&store)?, store.entrants()?)
    };
    let guild = GuildId::new(post.guild_id);
    let members: Vec<Option<u64>> = stream::iter(entrants.into_iter().filter(|entry| !entry.out))
        .map(|entry| async move {
            match ctx.http.get_member(guild, UserId::new(entry.user)).await {
                Ok(member) => Ok((!member.user.bot).then_some(entry.user)),
                Err(error)
                    if discord_reply(&error)
                        .is_some_and(|response| response.error.code == 10007) =>
                {
                    Ok(None)
                }
                Err(error) => Err(VizierError(format!(
                    "I couldn't check who's still in the server. {}",
                    discord_failure(&error)
                ))),
            }
        })
        .buffer_unordered(6)
        .try_collect()
        .await?;
    let pairs = cycle(members.into_iter().flatten().collect())?;
    {
        let store = db.lock();
        let config = enabled()?;
        if now() < config.signup_closes {
            return Err(VizierError(
                "Wait until sign-ups close to draw names.".into(),
            ));
        }
        drawing_open(&config, &store)?;
        store.draw(&pairs, now())?;
    }
    queue_edit(ctx);
    kick(ctx);
    Ok(())
}

pub async fn reassign(ctx: &Context, pair_id: i64, member: u64) -> Result<()> {
    let _action = ACTION.lock().await;
    let config = enabled()?;
    panel_address()?;
    if member == 0 {
        return Err(VizierError(
            "Choose a server member as the new Santa.".into(),
        ));
    }
    let db = db()?;
    let post = {
        let store = db.lock();
        drawing_open(&config, &store)?;
        event_post(&store)?
    };
    let member = ctx
        .http
        .get_member(GuildId::new(post.guild_id), UserId::new(member))
        .await
        .map_err(|error| {
            VizierError(format!(
                "I couldn't find that member in the server. {}",
                discord_failure(&error)
            ))
        })?;
    if member.user.bot {
        return Err(VizierError(
            "Choose a server member who can draw a gift.".into(),
        ));
    }
    {
        let store = db.lock();
        drawing_open(&enabled()?, &store)?;
        store.reassign(pair_id, member.user.id.get(), member.display_name(), now())?;
    }
    kick(ctx);
    Ok(())
}

pub async fn nudge(ctx: &Context) -> Result<()> {
    let _action = ACTION.lock().await;
    let config = enabled()?;
    panel_address()?;
    {
        let db = db()?.lock();
        drawing_open(&config, &db)?;
        if db.pairs()?.is_empty() {
            return Err(VizierError("Draw names before sending a reminder.".into()));
        }
        db.claim(NUDGE_REQUESTED, now())?;
    }
    kick(ctx);
    Ok(())
}

fn begin_reveal(store: &Store) -> Result<()> {
    if store.pairs()?.is_empty() {
        return Err(VizierError("Draw names before revealing the gifts.".into()));
    }
    if !store.claim(REVEAL_STARTED, now())? {
        return Err(VizierError("The gift reveal has already started.".into()));
    }
    Ok(())
}

pub async fn reveal(ctx: &Context) -> Result<()> {
    let _action = ACTION.lock().await;
    enabled()?;
    begin_reveal(&db()?.lock())?;
    queue_edit(ctx);
    kick(ctx);
    Ok(())
}

async fn update_post(ctx: &Context) -> Result<()> {
    let _edit = CARD_EDIT.lock().await;
    let config = settings()?;
    if !config.enabled {
        return Ok(());
    }
    let (post, count, rows, status) = {
        let store = db()?.lock();
        let Some(post) = store.post()? else {
            return Ok(());
        };
        let count = store.entrants()?.iter().filter(|entry| !entry.out).count();
        let (rows, status) = if store.claimed(REVEAL_STARTED)? {
            (button(ID_GIFT, "🎁 My gift"), " · Gifts are ready")
        } else if !store.pairs()?.is_empty() {
            (button(ID_TASK, "🎁 My Santa task"), " · Names are drawn")
        } else if now() >= config.signup_closes {
            (sign_up_buttons(), " · Sign-ups closed")
        } else {
            (sign_up_buttons(), "")
        };
        (post, count, rows, status)
    };
    let edit = EditMessage::new()
        .embed(sign_up_embed(&config, count, status))
        .components(rows)
        .allowed_mentions(CreateAllowedMentions::new());
    ChannelId::new(post.channel_id)
        .edit_message(&ctx.http, MessageId::new(post.message_id), edit)
        .await
        .map_err(|error| VizierError(discord_failure(&error)))?;
    Ok(())
}

fn queue_edit(ctx: &Context) {
    if EDIT_QUEUED.swap(true, Ordering::AcqRel) {
        return;
    }
    let ctx = ctx.clone();
    tokio::spawn(async move {
        for delay in [2, 5, 15] {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            if delay == 2 {
                EDIT_QUEUED.store(false, Ordering::Release);
            }
            match update_post(&ctx).await {
                Ok(()) => break,
                Err(error) => tracing::warn!(%error, "santa: couldn't update the sign-up post"),
            }
        }
    });
}

fn task_link(address: &str, pair: &Pair) -> CreateButton {
    CreateButton::new_link(format!("{address}/santa/{}", pair.token)).label("🎨 Draw your gift")
}

fn plain(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '*' | '_' | '~' | '`' | '|' | '[' | ']' | '<' | '>'
        ) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn task_text(pair: &Pair, config: &Settings) -> String {
    format!(
        "You're Secret Santa for **{}**.\nThey like: {}\n\nYour drawing is due {}.",
        plain(&pair.giftee_name),
        plain(&pair.likes),
        date(config.gifts_due)
    )
}

struct DeliveryFailure {
    text: String,
    rejected: bool,
}

async fn dm(
    ctx: &Context,
    user: u64,
    message: CreateMessage,
) -> std::result::Result<(), DeliveryFailure> {
    let send = async {
        let channel = UserId::new(user).create_dm_channel(&ctx.http).await?;
        channel
            .send_message(
                &ctx.http,
                message.allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
    };
    match tokio::time::timeout(Duration::from_secs(20), send).await {
        Ok(result) => result.map(|_| ()).map_err(|error| DeliveryFailure {
            text: discord_failure(&error),
            rejected: discord_reply(&error)
                .is_some_and(|reply| reply.status_code.is_client_error()),
        }),
        Err(_) => Err(DeliveryFailure {
            text: "Discord did not confirm delivery within 20 seconds.".into(),
            rejected: false,
        }),
    }
}

async fn assignments(ctx: &Context, config: &Settings, pairs: &[Pair]) -> Result<()> {
    let address = panel_address()?;
    for pair in pairs {
        let _action = ACTION.lock().await;
        if !control::on("VIZIER_SANTA", false) {
            break;
        }
        let db = db()?;
        if drawing_open(config, &db.lock()).is_err() {
            break;
        }
        if !db.lock().claim_assignment(pair, now())? {
            continue;
        }
        let message = CreateMessage::new()
            .content(task_text(pair, config))
            .flags(MessageFlags::SUPPRESS_EMBEDS)
            .components(vec![CreateActionRow::Buttons(vec![task_link(
                &address, pair,
            )])]);
        let result = dm(ctx, pair.santa, message).await;
        let store = db.lock();
        match result {
            Ok(()) => store.record_assignment(pair, None, now())?,
            Err(error) if error.rejected => {
                store.record_assignment(pair, Some(&error.text), now())?
            }
            Err(error) => {
                store.record_dm(pair.id, pair.santa, "assignment", Some(&error.text), now())?
            }
        }
    }
    Ok(())
}

async fn reminders(ctx: &Context, post: &Post, pairs: &[Pair]) -> Result<()> {
    let address = panel_address()?;
    let mut by_santa = BTreeMap::<u64, Vec<&Pair>>::new();
    for pair in pairs {
        by_santa.entry(pair.santa).or_default().push(pair);
    }
    for (santa, assignments) in by_santa {
        let _action = ACTION.lock().await;
        let config = settings()?;
        if !config.enabled {
            break;
        }
        let db = db()?;
        let remaining = {
            let store = db.lock();
            if drawing_open(&config, &store).is_err() {
                break;
            }
            if now() < config.gifts_due - NUDGE_LEAD && !store.claimed(NUDGE_REQUESTED)? {
                break;
            }
            let mut remaining = Vec::new();
            for pair in assignments {
                if store
                    .pair(pair.id)?
                    .is_some_and(|live| live.token == pair.token)
                    && store.gift(pair.id)?.is_none()
                {
                    remaining.push(pair);
                }
            }
            if remaining.is_empty() || !store.claim(&format!("nudge:{santa}"), now())? {
                continue;
            }
            store.claim(&format!("nudge-sending:{santa}"), now())?;
            remaining
        };
        let greeting = if now() >= config.gifts_due {
            "A little Secret Santa reminder"
        } else if now() >= config.gifts_due - NUDGE_LEAD {
            "2 days left"
        } else {
            "A Secret Santa reminder"
        };
        let (summary, links) = match remaining.as_slice() {
            [pair] => (
                format!(
                    "Your Secret Santa drawing for **{}**",
                    plain(&pair.giftee_name)
                ),
                vec![task_link(&address, pair)],
            ),
            _ => (
                format!("Your {} Secret Santa drawings", remaining.len()),
                vec![
                    CreateButton::new_link(format!(
                        "https://discord.com/channels/{}/{}/{}",
                        post.guild_id, post.channel_id, post.message_id
                    ))
                    .label("🎁 Open your Santa tasks"),
                ],
            ),
        };
        let verb = if remaining.len() == 1 { "is" } else { "are" };
        let message = CreateMessage::new()
            .content(format!(
                "{greeting} 🎨 {summary} {verb} due {}.",
                date(config.gifts_due)
            ))
            .flags(MessageFlags::SUPPRESS_EMBEDS)
            .components(vec![CreateActionRow::Buttons(links)]);
        let result = dm(ctx, santa, message).await;
        let store = db.lock();
        if !result.as_ref().is_err_and(|error| error.rejected) {
            store.lock_draw(now())?;
        }
        store.unclaim(&format!("nudge-sending:{santa}"))?;
        store.record_dm(
            remaining[0].id,
            santa,
            "nudge",
            result.as_ref().err().map(|error| error.text.as_str()),
            now(),
        )?;
    }
    Ok(())
}

struct Drawing {
    png: Vec<u8>,
    note: String,
    show_ok: bool,
    from_santa: bool,
}

fn christmas_card(name: &str) -> Result<Vec<u8>> {
    use cosmic_text::{
        Attrs, Buffer, Color as TextColor, Family, Metrics, Shaping, SwashCache, Weight,
    };
    use tiny_skia::{Color, FillRule, PathBuilder, Pixmap, Transform};

    let error = || VizierError("I couldn't make the Christmas card.".into());
    let mut card = Pixmap::new(800, 800).ok_or_else(error)?;
    card.fill(Color::from_rgba8(16, 46, 42, 255));
    let cream = [255, 238, 202];
    for (inset, alpha) in [(22.0, 95), (27.0, 180)] {
        let border =
            awards_card::rrect(inset, inset, 800.0 - inset * 2.0, 800.0 - inset * 2.0, 28.0)
                .ok_or_else(error)?;
        let stroke = tiny_skia::Stroke {
            width: 1.0,
            ..Default::default()
        };
        card.stroke_path(
            &border,
            &awards_card::paint(cream, alpha),
            &stroke,
            Transform::identity(),
            None,
        );
    }
    for &(x, y, r) in &[
        (158., 138., 3.),
        (217., 200., 4.),
        (586., 133., 4.),
        (629., 208., 3.),
        (111., 276., 4.),
        (677., 292., 5.),
        (167., 367., 5.),
        (624., 368., 3.),
        (95., 430., 2.),
        (712., 432., 3.),
        (240., 105., 2.),
        (558., 309., 4.),
    ] {
        awards_card::fill_circle(&mut card, x, y, r, cream);
    }
    for (top, half_width, color) in [
        (230.0, 154.0, [47, 117, 91]),
        (180.0, 120.0, [67, 136, 105]),
        (128.0, 85.0, [84, 153, 119]),
    ] {
        let mut branch = PathBuilder::new();
        branch.move_to(400.0, top);
        branch.line_to(400.0 + half_width, top + 147.0);
        branch.line_to(400.0 - half_width, top + 147.0);
        branch.close();
        let path = branch.finish().ok_or_else(error)?;
        card.fill_path(
            &path,
            &awards_card::paint(color, 255),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    for &(x, y, r, color) in &[
        (400., 128., 13., [252, 206, 112]),
        (384., 220., 8., [232, 113, 105]),
        (430., 261., 10., cream),
        (353., 308., 9., [252, 206, 112]),
        (456., 342., 8., [232, 113, 105]),
        (338., 351., 6., cream),
    ] {
        awards_card::fill_circle(&mut card, x, y, r, color);
    }

    let name: String = name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(36)
        .collect();
    let mut fonts = awards::fonts().lock();
    let mut cache = SwashCache::new();
    for (line, size, y, weight) in [
        ("Merry Christmas", 60.0, 445, Weight::BOLD),
        ("from Loduchand", 34.0, 525, Weight::NORMAL),
        (name.as_str(), 28.0, 634, Weight::SEMIBOLD),
    ] {
        let mut text = Buffer::new(&mut fonts, Metrics::new(size, size * 1.2));
        let style = Attrs::new().family(Family::SansSerif).weight(weight);
        text.set_text(&mut fonts, line, style, Shaping::Advanced);
        text.shape_until_scroll(&mut fonts, false);
        let width = text.layout_runs().next().map_or(0.0, |run| run.line_w);
        let x = ((800.0 - width) * 0.5).round() as i32;
        text.draw(
            &mut fonts,
            &mut cache,
            TextColor::rgb(cream[0], cream[1], cream[2]),
            |gx, gy, w, h, color| {
                awards_card::blend_rect(&mut card, x + gx, y + gy, w, h, color);
            },
        );
    }
    card.encode_png().map_err(|_| error())
}

async fn drawing(pair: &Pair) -> Result<Drawing> {
    let present = {
        let store = db()?.lock();
        let gift = store.gift(pair.id).and_then(|gift| {
            gift.map(|gift| {
                store.read_gift(&gift).map(|png| Drawing {
                    png,
                    note: gift.note,
                    show_ok: gift.show_ok,
                    from_santa: true,
                })
            })
            .transpose()
        });
        match gift {
            Ok(present) => present,
            Err(error) => {
                tracing::warn!(%error, pair = pair.id, "santa: couldn't read a saved gift; using the Christmas card");
                None
            }
        }
    };
    if let Some(present) = present {
        return Ok(present);
    }
    let name = pair.giftee_name.clone();
    let png = tokio::task::spawn_blocking(move || christmas_card(&name))
        .await
        .map_err(|error| VizierError(format!("Couldn't render the Christmas card: {error}")))??;
    Ok(Drawing {
        png,
        note: String::new(),
        show_ok: false,
        from_santa: false,
    })
}

fn with_note(text: String, note: &str) -> String {
    if note.is_empty() {
        text
    } else {
        format!("{text}\n\n{}", plain(note))
    }
}

fn gift_text(present: &Drawing) -> String {
    with_note(
        if present.from_santa {
            "🎁 Your Secret Santa made you this!"
        } else {
            "🎁 Merry Christmas! Here's a card from Loduchand."
        }
        .into(),
        &present.note,
    )
}

async fn reveal_gifts(ctx: &Context, post: &Post, pairs: &[Pair]) -> Result<()> {
    for pair in pairs {
        if !control::on("VIZIER_SANTA", false) {
            return Ok(());
        }
        let db = db()?;
        let dm_key = format!("reveal:{}", pair.id);
        let gallery_key = format!("gallery:{}", pair.id);
        let (send_dm, send_gallery) = {
            let store = db.lock();
            let send_dm = !store.claimed(&dm_key)?;
            let gallery_pending = !store.claimed(&gallery_key)?
                && (send_dm
                    || store
                        .gift(pair.id)
                        .is_ok_and(|gift| gift.is_some_and(|gift| gift.show_ok)));
            (send_dm, gallery_pending)
        };
        if !send_dm && !send_gallery {
            continue;
        }
        let present = drawing(pair).await?;
        if send_dm && db.lock().claim(&dm_key, now())? {
            let copy = format!(
                "{}\n\nYou can also open it from [the Secret Santa post](https://discord.com/channels/{}/{}/{}).",
                gift_text(&present),
                post.guild_id,
                post.channel_id,
                post.message_id
            );
            let message = CreateMessage::new()
                .content(copy)
                .components(button(ID_GUESS, "Guess your Santa"))
                .flags(MessageFlags::SUPPRESS_EMBEDS)
                .add_file(CreateAttachment::bytes(present.png.clone(), FILE));
            let result = dm(ctx, pair.giftee, message).await;
            db.lock().record_dm(
                pair.id,
                pair.giftee,
                "reveal",
                result.as_ref().err().map(|error| error.text.as_str()),
                now(),
            )?;
        }
        if send_gallery && present.show_ok && db.lock().claim(&gallery_key, now())? {
            let message = CreateMessage::new()
                .content(with_note(
                    format!("🎁 For <@{}>", pair.giftee),
                    &present.note,
                ))
                .allowed_mentions(CreateAllowedMentions::new())
                .flags(MessageFlags::SUPPRESS_EMBEDS)
                .add_file(CreateAttachment::bytes(present.png, FILE));
            if let Err(error) = ChannelId::new(post.channel_id)
                .send_message(&ctx.http, message)
                .await
            {
                tracing::warn!(pair = pair.id, error = %discord_failure(&error), "santa: gallery post failed");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    db()?.lock().claim(REVEAL_DONE, now())?;
    Ok(())
}

fn names_message(pairs: &[(Pair, Option<u64>)]) -> CreateMessage {
    let names = pairs
        .iter()
        .map(|(pair, guessed)| {
            let right = if *guessed == Some(pair.santa) {
                " · guessed right 🎉"
            } else {
                ""
            };
            format!("<@{}> → <@{}>{right}", pair.santa, pair.giftee)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let message = CreateMessage::new()
        .content("🎅 **Secret Santa names are out!**")
        .allowed_mentions(CreateAllowedMentions::new());
    if names.chars().count() <= 4096 {
        message.embed(CreateEmbed::new().description(names).color(0xb2303f))
    } else {
        let names = pairs
            .iter()
            .map(|(pair, guessed)| {
                let right = if *guessed == Some(pair.santa) {
                    " (guessed right)"
                } else {
                    ""
                };
                let santa = pair.santa_name.replace(['\r', '\n'], " ");
                let giftee = pair.giftee_name.replace(['\r', '\n'], " ");
                format!(
                    "{santa} ({}) → {giftee} ({}){right}",
                    pair.santa, pair.giftee
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        message.add_file(CreateAttachment::bytes(
            names.into_bytes(),
            "secret-santa-names.txt",
        ))
    }
}

async fn publish_names(ctx: &Context, post: &Post, pairs: Vec<Pair>) -> Result<()> {
    let db = db()?;
    let pairs = {
        let store = db.lock();
        pairs
            .into_iter()
            .map(|pair| {
                let guessed = store.guess_for(pair.giftee)?.map(|guess| guess.guessed);
                Ok((pair, guessed))
            })
            .collect::<Result<Vec<_>>>()?
    };
    let send_post = db.lock().claim("names:post", now())?;
    if send_post
        && let Err(error) = ChannelId::new(post.channel_id)
            .send_message(&ctx.http, names_message(&pairs))
            .await
    {
        tracing::warn!(error = %discord_failure(&error), "santa: names post failed");
    }
    for (pair, guessed) in pairs {
        if !control::on("VIZIER_SANTA", false) {
            return Ok(());
        }
        if !db.lock().claim(&format!("names:{}", pair.id), now())? {
            continue;
        }
        let guess = match guessed {
            Some(member) if member == pair.santa => "You guessed right! 🎉",
            Some(_) => "Your guess was off this time.",
            None => "Thanks for taking part!",
        };
        let message = CreateMessage::new().content(format!(
            "🎅 Your Secret Santa was <@{}>. {guess}",
            pair.santa
        ));
        let result = dm(ctx, pair.giftee, message).await;
        db.lock().record_dm(
            pair.id,
            pair.giftee,
            "names_out",
            result.as_ref().err().map(|error| error.text.as_str()),
            now(),
        )?;
    }
    db.lock().claim(NAMES_DONE, now())?;
    Ok(())
}

async fn drive(ctx: &Context) -> Result<()> {
    let Ok(_delivery) = DELIVERY.try_lock() else {
        return Ok(());
    };
    if !control::on("VIZIER_SANTA", false) {
        return Ok(());
    }
    let db = db()?;
    let (config, post, pairs, revealing) = {
        let _action = ACTION.lock().await;
        let config = settings()?;
        if !config.enabled {
            return Ok(());
        }
        let store = db.lock();
        let Some(post) = store.post()? else {
            return Ok(());
        };
        let time = now();
        if time >= config.signup_closes && store.claim(SIGNUPS_CLOSED, time)? {
            queue_edit(ctx);
        }
        let pairs = store.pairs()?;
        if pairs.is_empty() {
            return Ok(());
        }
        if time >= config.reveal && store.claim(REVEAL_STARTED, time)? {
            queue_edit(ctx);
        }
        (config, post, pairs, store.claimed(REVEAL_STARTED)?)
    };
    if !revealing {
        assignments(ctx, &config, &pairs).await?;
        let nudge_due =
            settings()?.gifts_due - NUDGE_LEAD <= now() || db.lock().claimed(NUDGE_REQUESTED)?;
        if nudge_due {
            reminders(ctx, &post, &pairs).await?;
        }
        return Ok(());
    }
    if !db.lock().claimed(REVEAL_DONE)? {
        reveal_gifts(ctx, &post, &pairs).await?;
    }
    let names_due = {
        let config = settings()?;
        let store = db.lock();
        config.enabled
            && store.claimed(REVEAL_DONE)?
            && !store.claimed(NAMES_DONE)?
            && (now() >= config.names_out || store.claimed(NAMES_STARTED)?)
    };
    if names_due {
        db.lock().claim(NAMES_STARTED, now())?;
        publish_names(ctx, &post, pairs).await?;
    }
    Ok(())
}

fn kick(ctx: &Context) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        if let Err(error) = drive(&ctx).await {
            tracing::warn!(%error, "santa: exchange check failed");
        }
    });
}

pub fn spawn(ctx: Context) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    queue_edit(&ctx);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(error) = drive(&ctx).await {
                tracing::warn!(%error, "santa: timer check failed");
            }
        }
    });
}

pub fn owns(id: &str) -> bool {
    id.starts_with("santa:")
}

fn whisper(content: impl Into<String>) -> CreateInteractionResponseMessage {
    CreateInteractionResponseMessage::new()
        .content(content)
        .ephemeral(true)
        .allowed_mentions(CreateAllowedMentions::new())
}

fn at_post(post: &Post, guild: Option<GuildId>, channel: ChannelId, message: u64) -> bool {
    guild.is_some_and(|id| id.get() == post.guild_id)
        && channel.get() == post.channel_id
        && message == post.message_id
}

fn can_sign_up(config: &Settings, store: &Store) -> Result<()> {
    if now() >= config.signup_closes || !store.pairs()?.is_empty() {
        return Err(VizierError(CLOSED.into()));
    }
    Ok(())
}

fn sign_up_response(
    component: &ComponentInteraction,
    joining: bool,
) -> Result<CreateInteractionResponse> {
    let config = enabled()?;
    let store = db()?.lock();
    let post = event_post(&store)?;
    if !at_post(
        &post,
        component.guild_id,
        component.channel_id,
        component.message.id.get(),
    ) {
        return Err(VizierError(
            "Use the Secret Santa sign-up post in the server.".into(),
        ));
    }
    can_sign_up(&config, &store)?;
    let user = component.user.id.get();
    if joining {
        let mut field =
            CreateInputText::new(InputTextStyle::Paragraph, "3 things you like", "likes")
                .required(true)
                .max_length(200);
        if let Some(entry) = store.entrant(user)?.filter(|entry| !entry.out) {
            field = field.value(entry.likes);
        }
        Ok(CreateInteractionResponse::Modal(
            CreateModal::new(format!("{ID_LIKES}{}", post.message_id), "🎅 Secret Santa")
                .components(vec![CreateActionRow::InputText(field)]),
        ))
    } else {
        let note = if store.leave(user)? {
            "You're out of Secret Santa."
        } else {
            "You're already out of Secret Santa."
        };
        Ok(CreateInteractionResponse::Message(whisper(note)))
    }
}

fn task_response(component: &ComponentInteraction) -> Result<CreateInteractionResponseMessage> {
    let config = enabled()?;
    let store = db()?.lock();
    let post = event_post(&store)?;
    let id = component.data.custom_id.as_str();
    let from_card = at_post(
        &post,
        component.guild_id,
        component.channel_id,
        component.message.id.get(),
    );
    let private_follow_up = id != ID_TASK
        && component.channel_id.get() == post.channel_id
        && component
            .guild_id
            .is_some_and(|guild| guild.get() == post.guild_id);
    if !(from_card || private_follow_up) {
        return Err(VizierError(
            "Use the Secret Santa post in the server.".into(),
        ));
    }
    drawing_open(&config, &store)?;
    let pairs: Vec<_> = store
        .pairs()?
        .into_iter()
        .filter(|pair| pair.santa == component.user.id.get())
        .collect();
    if pairs.is_empty() {
        return Err(VizierError(
            "You don't have a Secret Santa drawing assignment.".into(),
        ));
    }
    let address = panel_address()?;
    let selected = match &component.data.kind {
        ComponentInteractionDataKind::StringSelect { values } => {
            values.first().and_then(|value| value.parse::<i64>().ok())
        }
        _ => None,
    };
    if pairs.len() == 1 || selected.is_some() {
        let pair = match selected {
            Some(id) => pairs
                .iter()
                .find(|pair| pair.id == id)
                .ok_or_else(|| VizierError("That assignment has changed.".into()))?,
            None => &pairs[0],
        };
        return Ok(
            whisper(task_text(pair, &config)).components(vec![CreateActionRow::Buttons(vec![
                task_link(&address, pair),
            ])]),
        );
    }
    // A stand-in can have more than one person to draw for. Keep each link
    // private and fit even a long list into Discord's message limits.
    const PER_PAGE: usize = 25;
    let last = (pairs.len() - 1) / PER_PAGE;
    let page = id
        .strip_prefix(ID_TASK_PAGE)
        .and_then(|page| page.parse::<usize>().ok())
        .unwrap_or(0)
        .min(last);
    let options = pairs
        .iter()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
        .map(|pair| {
            serenity::all::CreateSelectMenuOption::new(
                pair.giftee_name.chars().take(100).collect::<String>(),
                pair.id.to_string(),
            )
        })
        .collect::<Vec<_>>();
    let menu = CreateSelectMenu::new(ID_TASK_PICK, CreateSelectMenuKind::String { options })
        .placeholder("Choose one of your drawing assignments");
    let mut rows = vec![CreateActionRow::SelectMenu(menu)];
    if last > 0 {
        let mut pages = Vec::new();
        if page > 0 {
            pages.push(CreateButton::new(format!("{ID_TASK_PAGE}{}", page - 1)).label("Previous"));
        }
        if page < last {
            pages.push(CreateButton::new(format!("{ID_TASK_PAGE}{}", page + 1)).label("Next"));
        }
        rows.push(CreateActionRow::Buttons(pages));
    }
    Ok(whisper("Who are you drawing for?").components(rows))
}

fn guess_response(
    component: &ComponentInteraction,
    saving: bool,
) -> Result<CreateInteractionResponseMessage> {
    let config = enabled()?;
    let store = db()?.lock();
    let giftee = component.user.id.get();
    if !store.claimed(REVEAL_STARTED)? || store.pair_for_giftee(giftee)?.is_none() {
        return Err(VizierError("Your gift hasn't been revealed yet.".into()));
    }
    if now() >= config.names_out || store.claimed(NAMES_STARTED)? {
        return Err(VizierError(
            "Guessing has closed. Check the Secret Santa channel for the names.".into(),
        ));
    }
    if store.guess_for(giftee)?.is_some() {
        return Err(VizierError("Your guess is already saved.".into()));
    }
    if saving {
        let ComponentInteractionDataKind::UserSelect { values } = &component.data.kind else {
            return Err(VizierError("Choose one member to guess.".into()));
        };
        let [guessed] = values.as_slice() else {
            return Err(VizierError("Choose one member to guess.".into()));
        };
        if !store.guess(giftee, guessed.get(), now())? {
            return Err(VizierError(
                "Your guess could not be saved. Check whether guessing has closed.".into(),
            ));
        }
        return Ok(whisper(format!(
            "Guess saved! We'll tell you on {}.",
            date(config.names_out)
        )));
    }
    let select = CreateSelectMenu::new(
        ID_PICK,
        CreateSelectMenuKind::User {
            default_users: None,
        },
    )
    .placeholder("Choose who you think drew it")
    .min_values(1)
    .max_values(1);
    Ok(
        whisper("Who do you think was your Secret Santa? You get one guess.")
            .components(vec![CreateActionRow::SelectMenu(select)]),
    )
}

fn lookup_gift(component: &ComponentInteraction) -> Result<(Pair, bool)> {
    let config = enabled()?;
    let store = db()?.lock();
    let post = event_post(&store)?;
    if !at_post(
        &post,
        component.guild_id,
        component.channel_id,
        component.message.id.get(),
    ) {
        return Err(VizierError(
            "Use the Secret Santa post in the server.".into(),
        ));
    }
    if !store.claimed(REVEAL_STARTED)? {
        return Err(VizierError("Gifts haven't been revealed yet.".into()));
    }
    let user = component.user.id.get();
    let pair = store
        .pair_for_giftee(user)?
        .ok_or_else(|| VizierError("There isn't a Secret Santa gift for you this time.".into()))?;
    let can_guess = now() < config.names_out
        && !store.claimed(NAMES_STARTED)?
        && store.guess_for(user)?.is_none();
    Ok((pair, can_guess))
}

async fn gift_response(ctx: &Context, component: &ComponentInteraction) {
    if let Err(error) = component.defer_ephemeral(&ctx.http).await {
        tracing::warn!(error = %discord_failure(&error), "santa: couldn't acknowledge the gift button");
        return;
    }
    let result = async {
        let (pair, can_guess) = lookup_gift(component)?;
        let present = drawing(&pair).await?;
        let mut response = EditInteractionResponse::new()
            .content(gift_text(&present))
            .allowed_mentions(CreateAllowedMentions::new())
            .flags(MessageFlags::SUPPRESS_EMBEDS)
            .new_attachment(CreateAttachment::bytes(present.png, FILE));
        if can_guess {
            response = response.components(button(ID_GUESS, "Guess your Santa"));
        }
        Ok(response)
    }
    .await;
    let response =
        result.unwrap_or_else(|error: VizierError| EditInteractionResponse::new().content(error.0));
    if let Err(error) = component.edit_response(&ctx.http, response).await {
        tracing::warn!(error = %discord_failure(&error), "santa: couldn't show a gift");
    }
}

pub async fn on_component(ctx: &Context, component: &ComponentInteraction) {
    let id = component.data.custom_id.as_str();
    if id == ID_GIFT {
        gift_response(ctx, component).await;
        return;
    }
    let response = match id {
        ID_IN | ID_OUT => sign_up_response(component, id == ID_IN),
        ID_TASK | ID_TASK_PICK => task_response(component).map(CreateInteractionResponse::Message),
        ID_GUESS | ID_PICK => {
            guess_response(component, id == ID_PICK).map(CreateInteractionResponse::Message)
        }
        _ if id.starts_with(ID_TASK_PAGE) => {
            task_response(component).map(CreateInteractionResponse::Message)
        }
        _ => Err(VizierError(UNAVAILABLE.into())),
    };
    if id == ID_OUT && response.is_ok() {
        queue_edit(ctx);
    }
    let response =
        response.unwrap_or_else(|error| CreateInteractionResponse::Message(whisper(error.0)));
    if let Err(error) = component.create_response(&ctx.http, response).await {
        tracing::warn!(error = %discord_failure(&error), "santa: couldn't answer a button");
    }
}

fn save_likes(modal: &ModalInteraction) -> Result<()> {
    let config = enabled()?;
    let store = db()?.lock();
    let post = event_post(&store)?;
    let message = modal
        .data
        .custom_id
        .strip_prefix(ID_LIKES)
        .and_then(|id| id.parse().ok());
    if !message.is_some_and(|id| at_post(&post, modal.guild_id, modal.channel_id, id)) {
        return Err(VizierError(
            "Use the Secret Santa sign-up post in the server.".into(),
        ));
    }
    can_sign_up(&config, &store)?;
    let likes = modal
        .data
        .components
        .iter()
        .flat_map(|row| &row.components)
        .find_map(|input| match input {
            ActionRowComponent::InputText(field) if field.custom_id == "likes" => {
                field.value.as_deref().map(str::trim)
            }
            _ => None,
        })
        .filter(|likes| !likes.is_empty() && likes.chars().count() <= 200)
        .ok_or_else(|| {
            VizierError("Tell us three things you like in 200 characters or fewer.".into())
        })?;
    let name = modal
        .member
        .as_ref()
        .map_or_else(|| modal.user.display_name(), |member| member.display_name());
    if !store.join(modal.user.id.get(), name, likes, now())? {
        return Err(VizierError(CLOSED.into()));
    }
    Ok(())
}

pub async fn on_modal(ctx: &Context, modal: &ModalInteraction) {
    let result = save_likes(modal);
    if result.is_ok() {
        queue_edit(ctx);
    }
    let text = result.map_or_else(
        |error| error.0,
        |()| "You're in! Your likes are saved. 🎅".into(),
    );
    if let Err(error) = modal
        .create_response(&ctx.http, CreateInteractionResponse::Message(whisper(text)))
        .await
    {
        tracing::warn!(error = %discord_failure(&error), "santa: couldn't confirm a sign-up");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    #[test]
    fn the_draw_is_one_cycle_for_every_supported_size() {
        for count in 3..=100 {
            let members: Vec<u64> = (1..=count).collect();
            let pairs: HashMap<_, _> = cycle(members.clone()).unwrap().into_iter().collect();
            assert_eq!(pairs.len(), members.len());
            assert_eq!(
                pairs.values().copied().collect::<HashSet<_>>(),
                members.into_iter().collect()
            );
            let mut seen = HashSet::new();
            let mut member = 1;
            for _ in 0..count {
                assert!(seen.insert(member));
                let other = pairs[&member];
                assert_ne!(other, member);
                assert_ne!(pairs[&other], member);
                member = other;
            }
            assert_eq!(member, 1);
        }
        for small in [vec![], vec![1], vec![1, 2]] {
            assert!(cycle(small).is_err());
        }
    }

    #[test]
    fn settings_dates_use_india_time() {
        let utc = DateTime::parse_from_rfc3339("2026-12-14T18:29:00Z")
            .unwrap()
            .timestamp();
        assert_eq!(parse_date(SIGNUP_DEFAULT), Some(utc));
        assert_eq!(parse_date("2026-12-14 23:59 IST"), Some(utc));
        assert_eq!(date(utc), "14 Dec 2026 at 23:59 IST");
        assert_eq!(parse_date("2026-02-30 10:00"), None);
        assert_eq!(parse_date("2026-12-14 23:59 UTC"), None);
    }

    #[test]
    fn phases_follow_the_clock_and_persisted_reveal() {
        let settings = Settings {
            enabled: true,
            channel: None,
            signup_closes: 10,
            gifts_due: 20,
            reveal: 30,
            names_out: 40,
        };
        assert_eq!(settings.phase(9, false, false, false), Phase::Signups);
        assert_eq!(settings.phase(10, false, false, false), Phase::AwaitingDraw);
        assert_eq!(settings.phase(10, true, false, false), Phase::Drawing);
        assert_eq!(settings.phase(20, true, false, false), Phase::GiftsDue);
        assert_eq!(settings.phase(20, true, true, false), Phase::Revealed);
        assert_eq!(settings.phase(30, true, false, false), Phase::Revealed);
        assert_eq!(settings.phase(40, true, true, true), Phase::NamesOut);
        assert_eq!(
            Settings {
                enabled: false,
                ..settings
            }
            .phase(40, true, true, true),
            Phase::Off
        );
    }

    #[test]
    fn the_fallback_card_is_a_png() {
        let png = christmas_card("A Secret Santa giftee").unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (800, 800));
    }
}
