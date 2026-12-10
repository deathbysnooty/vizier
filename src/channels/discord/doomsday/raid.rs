//! Doom's raids, live health cards, channel takeovers, and the Final Battle.

#[path = "raid_channels.rs"]
mod channels;
#[path = "raid_schedule.rs"]
mod schedule;
#[path = "raid_store.rs"]
mod store;

use std::{collections::HashMap, future::Future, sync::LazyLock, time::Duration};

use chrono::{FixedOffset, Utc};
use rusqlite::Connection;
use serenity::all::{
    ActionRowComponent, ButtonKind, ButtonStyle, ChannelId, ComponentInteraction, Context,
    CreateActionRow, CreateAllowedMentions, CreateAttachment, CreateButton,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage, EditAttachments,
    EditMessage, GetMessages, GuildId, HttpError, MessageId, Nonce, ReactionType,
};
use tokio::{
    sync::Mutex,
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

use super::{Phase, art, db, ends_at, entry, final_at, phase, squads_enabled, squads_open, starts_at};
use store::{Action, HitResult, Hitter, NewRaid, Press, Raid, RaidState};

pub const SCHEMA: &str = concat!(
    include_str!("raid_store.sql"),
    include_str!("raid_channels.sql"),
    include_str!("raid_schedule.sql")
);

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    store::migrate(conn)
}

const PREFIX: &str = "dd:raid:";
const CARD_INTERVAL: Duration = Duration::from_secs(3);
const DISCORD_WAIT: Duration = Duration::from_secs(12);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);
const AVATAR_WAIT: Duration = Duration::from_secs(2);
/// A busy chat pushes the raid card up out of sight. Once this many messages sit
/// under it, the card is posted again at the bottom and the old one deleted.
const BUMP_AFTER: u8 = 8;
/// How often the channel is checked for that, per raid.
const BUMP_CHECK: Duration = Duration::from_secs(8);
/// When each open raid's channel was last checked for a bump.
static BUMP_CHECKED: LazyLock<parking_lot::Mutex<HashMap<i64, std::time::Instant>>> =
    LazyLock::new(|| parking_lot::Mutex::new(HashMap::new()));

static RUNTIME: LazyLock<Mutex<Runtime>> = LazyLock::new(|| Mutex::new(Runtime::default()));

#[derive(Default)]
struct Runtime {
    watcher: Option<(i64, JoinHandle<()>)>,
    cleanup: Option<JoinHandle<()>>,
    cards: HashMap<i64, CardUpdate>,
    avatars: HashMap<i64, HashMap<u64, Option<Vec<u8>>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardView {
    Live { hp: i64, squads: bool },
    Closed,
    Missing,
}

struct CardUpdate {
    next_edit: Instant,
    displayed: Option<CardView>,
}

impl Runtime {
    fn watch(&mut self, ctx: &Context, id: i64) {
        if self
            .watcher
            .as_ref()
            .is_some_and(|(active, task)| *active == id && !task.is_finished())
        {
            return;
        }
        let ctx = ctx.clone();
        self.watcher = Some((id, tokio::spawn(async move { watch_raid(&ctx, id).await })));
    }

    fn remember_card(&mut self, id: i64, displayed: Option<CardView>) {
        self.cards.insert(
            id,
            CardUpdate {
                next_edit: Instant::now() + CARD_INTERVAL,
                displayed,
            },
        );
    }

    fn retry_cleanup(&mut self, ctx: &Context) {
        if self
            .cleanup
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let ctx = ctx.clone();
        self.cleanup = Some(tokio::spawn(async move {
            loop {
                sleep(CLEANUP_INTERVAL).await;
                let mut runtime = RUNTIME.lock().await;
                let now = Utc::now().timestamp();
                if !matches!(phase(now), Phase::Off | Phase::Over)
                    || !cleanup(&ctx, &mut runtime, now).await
                {
                    break;
                }
            }
        }));
    }

    async fn people(
        &mut self,
        ctx: &Context,
        raid: i64,
        top: &[Hitter],
    ) -> Vec<(art::Person, i64)> {
        let avatars = self.avatars.entry(raid).or_default();
        let displayed = &top[..top.len().min(3)];
        let missing: Vec<_> = displayed
            .iter()
            .map(|hitter| hitter.user_id)
            .filter(|user| !avatars.contains_key(user))
            .collect();
        let fetched = futures::future::join_all(missing.into_iter().map(|user| async move {
            let avatar = timeout(AVATAR_WAIT, entry::profile(ctx, user, None))
                .await
                .ok()
                .and_then(|person| person.avatar);
            (user, avatar)
        }))
        .await;
        avatars.extend(fetched);
        displayed
            .iter()
            .map(|hitter| {
                (
                    art::Person {
                        name: hitter.name.clone(),
                        avatar: avatars.get(&hitter.user_id).cloned().flatten(),
                        squad: hitter.squad.clone(),
                    },
                    hitter.damage,
                )
            })
            .collect()
    }
}

/// Buttons whose custom_id starts with `dd:raid:`. Returns true if handled.
pub async fn on_component(ctx: &Context, c: &ComponentInteraction) -> bool {
    let Some(button) = c.data.custom_id.strip_prefix(PREFIX) else {
        return false;
    };

    let text = match press(ctx, c, button) {
        Ok(HitResult::Applied {
            damage,
            combo: true,
        }) => format!("💥 **{damage} damage!** Squad combo!"),
        Ok(HitResult::Applied {
            damage,
            combo: false,
        }) => format!("💥 **{damage} damage!**"),
        Ok(HitResult::Cooldown { seconds }) => format!("Wait {seconds}s for your next hit."),
        Ok(HitResult::PowerUsed) => "Power move already used in this raid.".to_owned(),
        Ok(HitResult::Closed) => "This raid has closed.".to_owned(),
        Err(err) => {
            tracing::warn!(%err, "doomsday: could not record raid hit");
            "Couldn't land that hit. Try again.".to_owned()
        }
    };
    let response = CreateInteractionResponseMessage::new()
        .content(text)
        .ephemeral(true)
        .allowed_mentions(CreateAllowedMentions::new());
    if let Err(err) =
        discord(c.create_response(&ctx.http, CreateInteractionResponse::Message(response))).await
    {
        tracing::debug!(%err, "doomsday: could not acknowledge raid hit");
    }
    true
}

fn parse_button(button: &str) -> Option<(i64, Action)> {
    let (id, action) = button.split_once(':')?;
    let id = id.parse().ok().filter(|id| *id > 0)?;
    let action = match action {
        "hit" => Action::Hit,
        "power" => Action::Power,
        _ => return None,
    };
    Some((id, action))
}

fn press(ctx: &Context, c: &ComponentInteraction, button: &str) -> rusqlite::Result<HitResult> {
    let (Some(db), Some(guild), Some((raid_id, action))) = (db(), c.guild_id, parse_button(button))
    else {
        return Ok(HitResult::Closed);
    };
    if c.user.bot || c.message.author.id != ctx.cache.current_user().id {
        return Ok(HitResult::Closed);
    }

    let now = Utc::now();
    let current_phase = phase(now.timestamp());
    if !matches!(current_phase, Phase::Running | Phase::Final) {
        return Ok(HitResult::Closed);
    }
    let boosted = matches!(action, Action::Power)
        && schedule::power_boost(ctx, guild, c.user.id, now.timestamp());
    let conn = db.lock();
    let Some(raid) = store::get(&conn, raid_id)? else {
        return Ok(HitResult::Closed);
    };
    if raid.final_battle != (current_phase == Phase::Final) {
        return Ok(HitResult::Closed);
    }

    store::hit(
        &conn,
        Press {
            raid_id,
            user_id: c.user.id.get(),
            name: c
                .member
                .as_ref()
                .map_or_else(|| c.user.display_name(), |m| m.display_name()),
            now_ms: now.timestamp_millis(),
            action,
            boosted,
            guild_id: guild.get(),
            channel_id: c.channel_id.get(),
            message_id: c.message.id.get(),
        },
        squads_enabled(),
    )
}

/// Called about every 30 s to schedule, resume, or settle raids.
pub async fn tick(ctx: &Context, now: i64) {
    let mut runtime = RUNTIME.lock().await;
    if matches!(phase(now), Phase::Off | Phase::Over) {
        if cleanup(ctx, &mut runtime, now).await {
            runtime.retry_cleanup(ctx);
        }
    } else {
        channels::release_all(ctx, true).await;
        if let Err(err) = advance(ctx, &mut runtime, now).await {
            tracing::warn!(%err, "doomsday: raid tick failed");
        }
    }
}

/// Channels Doom holds right now.
pub fn taken_channels(conn: &Connection) -> rusqlite::Result<Vec<u64>> {
    channels::taken_channels(conn)
}

/// Mark every current channel takeover inside the transaction that creates a Snap.
pub(super) fn queue_snap_release(conn: &Connection) -> rusqlite::Result<()> {
    channels::queue_snap_release(conn)
}

/// Restore the channels marked by a Snap. The raid tick retries pending renames.
pub(super) async fn release_snap_channels(ctx: &Context) {
    let _runtime = RUNTIME.lock().await;
    channels::release_all(ctx, true).await;
}

/// Give every taken channel its name back (event switched off, or the end).
pub async fn release_all(ctx: &Context) {
    let mut runtime = RUNTIME.lock().await;
    let now = Utc::now().timestamp();
    if cleanup(ctx, &mut runtime, now).await {
        runtime.retry_cleanup(ctx);
    }
}

async fn cleanup(ctx: &Context, runtime: &mut Runtime, now: i64) -> bool {
    let inactive = matches!(phase(now), Phase::Off | Phase::Over);
    let close_failed = if inactive && let Err(err) = advance(ctx, runtime, now).await {
        tracing::warn!(%err, "doomsday: could not close raid during channel cleanup");
        true
    } else {
        false
    };
    let channels_pending = channels::release_all(ctx, false).await;
    let reports_pending = inactive
        && db()
            .is_some_and(|db| !store::unreported(&db.lock()).is_ok_and(|raids| raids.is_empty()));
    close_failed || channels_pending || reports_pending
}

async fn advance(ctx: &Context, runtime: &mut Runtime, now: i64) -> anyhow::Result<()> {
    let Some(db) = db() else {
        return Ok(());
    };
    let event = phase(now);
    let active = store::current(&db.lock())?;
    let mut still_open = None;
    if let Some(raid) = active {
        if raid.message_id.is_none() {
            recover_card(ctx, &raid).await?;
        }
        let conn = db.lock();
        if let Some(current) = store::current(&conn)?
            && !close_if_due(&conn, &current, event, now)?
        {
            still_open = Some(current);
        }
    }

    report_pending(ctx, runtime, event).await?;
    let raid = match still_open {
        Some(raid) => Some(raid),
        None => reserve(ctx, now, event)?,
    };
    if let Some(raid) = raid {
        if raid.message_id.is_none() {
            post_open(ctx, runtime, &raid).await?;
        }
        runtime.watch(ctx, raid.id);
    }
    Ok(())
}

fn close_if_due(conn: &Connection, raid: &Raid, event: Phase, now: i64) -> rusqlite::Result<bool> {
    let expired = now >= raid.ends_at
        || (!raid.final_battle && event == Phase::Final)
        || event == Phase::Over;
    let cancelled = !expired
        && (matches!(event, Phase::Off | Phase::Before)
            || (raid.final_battle && event == Phase::Running)
            || (raid.message_id.is_none() && now >= raid.launch_by));
    if cancelled || expired {
        store::close_open(conn, raid.id, now, cancelled)?;
        return Ok(true);
    }
    Ok(false)
}

fn reserve(ctx: &Context, now: i64, event: Phase) -> rusqlite::Result<Option<Raid>> {
    if !matches!(event, Phase::Running | Phase::Final) {
        return Ok(None);
    }
    let (Some(db), Some(guild)) = (db(), super::event_guild(ctx)) else {
        return Ok(None);
    };

    let final_battle = event == Phase::Final;
    let (slot, launch_by, deadline) = if final_battle {
        let deadline = ends_at().saturating_sub(120);
        if now >= deadline {
            return Ok(None);
        }
        (0, deadline, deadline)
    } else {
        let seed = schedule::seed(&db.lock())?;
        let Some(slot) = schedule::due_slot(now, starts_at(), final_at(), guild.get(), seed) else {
            return Ok(None);
        };
        (
            slot.key,
            slot.ends_at,
            (now + schedule::raid_mins() * 60).min(final_at()),
        )
    };

    if store::scheduled(&db.lock(), slot, final_battle)? {
        return Ok(None);
    }
    let Some(channel) = channels::raid_channel(ctx, guild, now, None) else {
        return Ok(None);
    };
    let hp = store::max_hp(schedule::active_count(ctx, guild, now), final_battle);
    store::reserve(
        &db.lock(),
        NewRaid {
            slot,
            guild_id: guild.get(),
            channel_id: channel.get(),
            created_at: now,
            launch_by,
            ends_at: deadline,
            max_hp: hp,
            final_battle,
        },
    )
}

async fn post_open(ctx: &Context, runtime: &mut Runtime, raid: &Raid) -> anyhow::Result<()> {
    let Some(db) = db() else {
        return Ok(());
    };
    let channel = ChannelId::new(raid.channel_id);
    let squads = squads_open(Utc::now().timestamp());
    let mut message =
        new_post(raid.id, "open", live_caption(raid, squads)).components(vec![buttons(raid.id)]);
    if let Some(png) = live_art(raid, Vec::new()).await {
        message = message.add_file(CreateAttachment::bytes(png, "doom-raid.png"));
    }
    let now = Utc::now().timestamp();
    if now >= raid.ends_at.min(raid.launch_by)
        || phase(now)
            != if raid.final_battle {
                Phase::Final
            } else {
                Phase::Running
            }
    {
        return Ok(());
    }
    let posted = discord(channel.send_message(&ctx.http, message)).await?;
    store::attach_message(&db.lock(), raid.id, posted.id.get())?;
    runtime.remember_card(raid.id, Some(CardView::Live { hp: raid.hp, squads }));
    Ok(())
}

/// Recover the message if Discord accepted a send before its ID was saved.
async fn recover_card(ctx: &Context, raid: &Raid) -> anyhow::Result<()> {
    let Some(db) = db() else { return Ok(()) };
    let first_id = super::super::msglog::first_id_at(raid.created_at.saturating_mul(1000));
    if first_id == 0 {
        return Ok(());
    }
    let channel = ChannelId::new(raid.channel_id);
    let query = GetMessages::new()
        .after(MessageId::new(first_id))
        .limit(100);
    let messages = match discord(channel.messages(&ctx.http, query)).await {
        Ok(messages) => messages,
        Err(err) if unavailable(&err) => return Ok(()),
        Err(err) => {
            tracing::debug!(raid = raid.id, %err, "doomsday: could not look up raid card");
            return Ok(());
        }
    };
    let bot = ctx.cache.current_user().id;
    let button = format!("{PREFIX}{}:hit", raid.id);
    if let Some(message) = messages.iter().find(|message| {
        message.author.id == bot
            && message
                .components
                .iter()
                .flat_map(|row| &row.components)
                .any(|item| {
                    matches!(item, ActionRowComponent::Button(b)
                if matches!(&b.data, ButtonKind::NonLink { custom_id, .. } if custom_id == &button))
                })
    }) {
        store::attach_message(&db.lock(), raid.id, message.id.get())?;
    }
    Ok(())
}

async fn watch_raid(ctx: &Context, id: i64) {
    loop {
        sleep(CARD_INTERVAL).await;
        let mut runtime = RUNTIME.lock().await;
        match watch_once(ctx, &mut runtime, id).await {
            Ok(true) => {}
            Ok(false) => break,
            Err(err) => tracing::warn!(raid = id, %err, "doomsday: raid card refresh failed"),
        }
    }
}

async fn watch_once(ctx: &Context, runtime: &mut Runtime, id: i64) -> anyhow::Result<bool> {
    let Some(db) = db() else {
        return Ok(false);
    };
    let now = Utc::now().timestamp();
    let event = phase(now);
    let open = {
        let conn = db.lock();
        match store::get(&conn, id)? {
            Some(raid)
                if raid.state == RaidState::Open && !close_if_due(&conn, &raid, event, now)? =>
            {
                Some(raid)
            }
            _ => None,
        }
    };
    if let Some(raid) = open {
        if bump_if_buried(ctx, runtime, &raid).await? {
            return Ok(true);
        }
        update_live(ctx, runtime, &raid).await?;
        return Ok(true);
    }
    // The periodic tick also retries failed result deliveries.
    report_pending(ctx, runtime, event).await?;
    Ok(false)
}

async fn report_pending(ctx: &Context, runtime: &mut Runtime, event: Phase) -> anyhow::Result<()> {
    let Some(db) = db() else { return Ok(()) };
    let pending = {
        let conn = db.lock();
        let pending = store::unreported(&conn)?;
        // Score every finished fight before any Discord edits or renames.
        for raid in &pending {
            if !raid.settled {
                store::settle(&conn, raid.id, false, squads_enabled())?;
            }
        }
        pending
    };
    for raid in pending {
        if let Err(err) = report(ctx, runtime, &raid, event).await {
            tracing::warn!(raid = raid.id, %err, "doomsday: could not finish raid");
        }
    }
    Ok(())
}

/// Re-post the raid card at the bottom of the channel when chat has buried it,
/// so the buttons stay in reach. Returns true when it moved the card.
async fn bump_if_buried(ctx: &Context, runtime: &mut Runtime, raid: &Raid) -> anyhow::Result<bool> {
    let Some(old) = raid.message_id else { return Ok(false) };
    {
        let mut checked = BUMP_CHECKED.lock();
        let now = std::time::Instant::now();
        if checked.get(&raid.id).is_some_and(|at| now.duration_since(*at) < BUMP_CHECK) {
            return Ok(false);
        }
        checked.insert(raid.id, now);
    }
    let channel = ChannelId::new(raid.channel_id);
    let under = discord(channel.messages(&ctx.http, GetMessages::new().after(MessageId::new(old)).limit(BUMP_AFTER))).await?;
    if under.len() < usize::from(BUMP_AFTER) {
        return Ok(false);
    }
    let Some(db) = db() else { return Ok(false) };
    let squads = squads_open(Utc::now().timestamp());
    let (current, top) = {
        let conn = db.lock();
        let Some(current) = store::get(&conn, raid.id)?.filter(|r| r.state == RaidState::Open) else {
            return Ok(false);
        };
        let top = store::top(&conn, raid.id, squads)?;
        (current, top)
    };
    let people = runtime.people(ctx, current.id, &top).await;
    let png = live_art(&current, people).await;
    let mut caption = live_caption(&current, squads);
    if png.is_none() {
        caption.push_str(&top_caption(&top));
    }
    let mut message = CreateMessage::new()
        .content(caption)
        .allowed_mentions(CreateAllowedMentions::new())
        .components(vec![buttons(current.id)]);
    if let Some(png) = png {
        message = message.add_file(CreateAttachment::bytes(png, "doom-raid.png"));
    }
    let posted = discord(channel.send_message(&ctx.http, message)).await?;
    let moved = store::move_message(&db.lock(), current.id, old, posted.id.get())?;
    if !moved {
        // The raid closed or moved meanwhile: take the new copy down again.
        let _ = discord(channel.delete_message(&ctx.http, posted.id)).await;
        return Ok(false);
    }
    let _ = discord(channel.delete_message(&ctx.http, MessageId::new(old))).await;
    runtime.remember_card(current.id, Some(CardView::Live { hp: current.hp, squads }));
    Ok(true)
}

async fn update_live(ctx: &Context, runtime: &mut Runtime, raid: &Raid) -> anyhow::Result<()> {
    let squads = squads_open(Utc::now().timestamp());
    if raid.message_id.is_none()
        || runtime.cards.get(&raid.id).is_some_and(|card| {
            card.next_edit > Instant::now()
                || matches!(card.displayed, Some(CardView::Missing))
                || card.displayed == Some(CardView::Live { hp: raid.hp, squads })
        })
    {
        return Ok(());
    }

    let Some(db) = db() else { return Ok(()) };
    let (raid, top) = {
        let conn = db.lock();
        let Some(current) = store::get(&conn, raid.id)?.filter(|r| r.state == RaidState::Open)
        else {
            return Ok(());
        };
        let top = store::top(&conn, raid.id, squads)?;
        (current, top)
    };
    let Some(message) = raid.message_id else {
        return Ok(());
    };
    let people = runtime.people(ctx, raid.id, &top).await;
    let png = live_art(&raid, people).await;
    let mut caption = live_caption(&raid, squads);
    if png.is_none() {
        caption.push_str(&top_caption(&top));
    }
    let mut attachments = EditAttachments::new();
    if let Some(png) = png {
        attachments = attachments.add(CreateAttachment::bytes(png, "doom-raid.png"));
    }
    let edit = EditMessage::new()
        .content(caption)
        .attachments(attachments)
        .allowed_mentions(CreateAllowedMentions::new());
    let displayed = CardView::Live { hp: raid.hp, squads };
    edit_card(ctx, runtime, &raid, message, edit, displayed).await
}

async fn edit_card(
    ctx: &Context,
    runtime: &mut Runtime,
    raid: &Raid,
    message: u64,
    edit: EditMessage,
    displayed: CardView,
) -> anyhow::Result<()> {
    if let Some(card) = runtime.cards.get(&raid.id) {
        sleep_until(card.next_edit).await;
    }
    let edit =
        ChannelId::new(raid.channel_id).edit_message(&ctx.http, MessageId::new(message), edit);
    let result = discord(edit).await;
    let view = match &result {
        Ok(_) => Some(displayed),
        Err(err) if unavailable(err) => Some(CardView::Missing),
        Err(_) => runtime.cards.get(&raid.id).and_then(|card| card.displayed),
    };
    runtime.remember_card(raid.id, view);
    if view == Some(CardView::Missing) {
        return Ok(());
    }
    result.map(|_| ())
}

async fn report(
    ctx: &Context,
    runtime: &mut Runtime,
    raid: &Raid,
    event: Phase,
) -> anyhow::Result<()> {
    let Some(db) = db() else {
        return Ok(());
    };
    if let Some(message) = raid.message_id {
        let (mut taken, mut freed) = (None, None);
        if raid.state != RaidState::Cancelled {
            let guild = GuildId::new(raid.guild_id);
            let may_take = matches!(event, Phase::Running | Phase::Final)
                && matches!(phase(Utc::now().timestamp()), Phase::Running | Phase::Final);
            if raid.state == RaidState::Lost && may_take {
                taken = channels::take(
                    ctx,
                    guild,
                    raid.id,
                    raid.finished_at.unwrap_or(raid.ends_at),
                )
                .await?;
            }
            if raid.state == RaidState::Won {
                freed = channels::liberate(ctx, guild, raid.id).await?;
            }
            if freed.is_some() {
                store::settle(&db.lock(), raid.id, true, squads_enabled())?;
            }
        }
        if !runtime.cards.get(&raid.id).is_some_and(|card| {
            matches!(card.displayed, Some(CardView::Closed | CardView::Missing))
        }) {
            let edit = EditMessage::new()
                .content(closed_caption(raid))
                .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])])
                .attachments(EditAttachments::new())
                .allowed_mentions(CreateAllowedMentions::new());
            edit_card(ctx, runtime, raid, message, edit, CardView::Closed).await?;
        }
        if raid.state != RaidState::Cancelled {
            post_result(ctx, runtime, raid, taken, freed).await?;
        }
    }
    store::mark_reported(&db.lock(), raid.id)?;
    runtime.cards.remove(&raid.id);
    runtime.avatars.remove(&raid.id);
    Ok(())
}

async fn post_result(
    ctx: &Context,
    runtime: &mut Runtime,
    raid: &Raid,
    taken: Option<String>,
    freed: Option<String>,
) -> anyhow::Result<()> {
    let damage = raid.max_hp - raid.hp;
    let mut caption = format!("{}\n**{damage} damage** dealt.", closed_caption(raid));
    if let Some(name) = &taken {
        caption.push_str(&format!("\n🔒 Doom took **#{name}**."));
    }
    if let Some(name) = &freed {
        caption.push_str(&format!("\n🔓 **#{name}** is free!"));
    }
    if squads_enabled() && raid.final_battle
        && let Some(squad) = db()
            .map(|db| store::final_bonus_squad(&db.lock(), raid.id))
            .transpose()?
            .flatten()
    {
        caption.push_str(&format!("\n🏆 **{squad}** gets **+{} squad points**.", store::SQUAD_BONUS));
    }
    let won = raid.state == RaidState::Won;
    let top = hitters(raid.id)?;
    let people = runtime.people(ctx, raid.id, &top).await;
    let (result_art, takeover_art) = tokio::task::spawn_blocking({
        move || {
            let result = art::raid_result(won, damage, &people, taken.as_deref());
            let takeover = taken.as_deref().and_then(art::takeover);
            (result, takeover)
        }
    })
    .await
    .unwrap_or_default();
    if result_art.is_none() {
        caption.push_str(&top_caption(&top));
    }
    let mut post = new_post(raid.id, "end", caption)
        .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])]);
    if let Some(png) = result_art {
        post = post.add_file(CreateAttachment::bytes(png, "doom-result.png"));
    }
    if let Some(png) = takeover_art {
        post = post.add_file(CreateAttachment::bytes(png, "doom-takeover.png"));
    }

    let original = ChannelId::new(raid.channel_id);
    match discord(original.send_message(&ctx.http, post.clone())).await {
        Ok(_) => Ok(()),
        Err(err) if unavailable(&err) => {
            let guild = GuildId::new(raid.guild_id);
            let Some(channel) =
                channels::raid_channel(ctx, guild, Utc::now().timestamp(), Some(original))
            else {
                return Err(err);
            };
            discord(channel.send_message(&ctx.http, post)).await?;
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn hitters(id: i64) -> rusqlite::Result<Vec<Hitter>> {
    match db() {
        Some(db) => store::top(&db.lock(), id, squads_enabled()),
        None => Ok(Vec::new()),
    }
}

async fn live_art(raid: &Raid, top: Vec<(art::Person, i64)>) -> Option<Vec<u8>> {
    let Raid {
        hp,
        max_hp,
        ends_at,
        final_battle,
        ..
    } = *raid;
    let label = chrono::DateTime::from_timestamp(ends_at, 0)
        .zip(FixedOffset::east_opt(19_800))
        .map_or_else(String::new, |(ends, ist)| {
            ends.with_timezone(&ist).format("%H:%M IST").to_string()
        });
    tokio::task::spawn_blocking(move || art::raid(hp, max_hp, &label, &top, final_battle))
        .await
        .ok()
        .flatten()
}

fn buttons(id: i64) -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new(format!("{PREFIX}{id}:hit"))
            .label("Hit")
            .emoji(ReactionType::Unicode("👊".to_owned()))
            .style(ButtonStyle::Danger),
        CreateButton::new(format!("{PREFIX}{id}:power"))
            .label("Power move")
            .emoji(ReactionType::Unicode("⚡".to_owned()))
            .style(ButtonStyle::Primary),
        entry::event_button(),
    ])
}

fn live_caption(raid: &Raid, squads: bool) -> String {
    let title = if raid.final_battle {
        format!("**Final Battle!** Damage scores **2×**, up to **{} points** each.", store::FINAL_CAP)
    } else {
        "**Doom aa gaya!**".to_owned()
    };
    let combo = if squads {
        " Squadmates hit within 10s for +10% damage."
    } else {
        ""
    };
    format!(
        "{title}\n**{}/{} HP** · Ends <t:{}:R>\nHit every 4s. One Power move each, boosted by voice or chat in the last 10 min.{combo}",
        raid.hp, raid.max_hp, raid.ends_at
    )
}

fn closed_caption(raid: &Raid) -> &'static str {
    match raid.state {
        RaidState::Won => "**Doom is down!**",
        RaidState::Lost => "**Time's up. Doom held the line.**",
        RaidState::Open | RaidState::Cancelled => "**Raid closed.**",
    }
}

fn top_caption(top: &[Hitter]) -> String {
    if top.is_empty() {
        return String::new();
    }
    let names: Vec<_> = top
        .iter()
        .map(|h| format!("<@{}> ({})", h.user_id, h.damage))
        .collect();
    format!("\nTop hitters · {}", names.join(" · "))
}

fn post_nonce(id: i64, suffix: &str) -> String {
    format!("dd:{id:x}:{suffix}")
}

fn new_post(id: i64, suffix: &str, caption: String) -> CreateMessage {
    CreateMessage::new()
        .content(caption)
        .allowed_mentions(CreateAllowedMentions::new())
        .nonce(Nonce::String(post_nonce(id, suffix)))
        .enforce_nonce(true)
}

async fn discord<T>(request: impl Future<Output = serenity::Result<T>>) -> anyhow::Result<T> {
    Ok(timeout(DISCORD_WAIT, request).await??)
}

fn unavailable(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<serenity::Error>(),
        Some(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
            if matches!(response.error.code, 10003 | 10008 | 50001 | 50013)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raid_button_ids_are_short_and_only_accept_known_actions() {
        assert!(matches!(parse_button("42:hit"), Some((42, Action::Hit))));
        assert!(matches!(
            parse_button("42:power"),
            Some((42, Action::Power))
        ));
        assert!(parse_button("0:hit").is_none());
        assert!(parse_button("42:healing").is_none());
        assert!(parse_button("42:hit:extra").is_none());
        assert!(format!("{PREFIX}{}:power", i64::MAX).len() <= 100);
    }

    #[test]
    fn discord_post_nonces_fit_and_distinguish_open_from_result() {
        let open = post_nonce(i64::MAX, "open");
        assert!(open.len() <= 25);
        assert_ne!(open, post_nonce(i64::MAX, "end"));
    }

    #[test]
    fn deadline_recovery_distinguishes_posted_fights_from_pending_launches() {
        let conn = super::super::memory();
        let new_raid = |slot, final_battle| NewRaid {
            slot,
            guild_id: 10,
            channel_id: 20,
            created_at: 100,
            launch_by: 130,
            ends_at: 460,
            max_hp: 200,
            final_battle,
        };
        let pending = store::reserve(&conn, new_raid(100, false))
            .unwrap()
            .unwrap();
        assert!(!close_if_due(&conn, &pending, Phase::Running, 129).unwrap());
        assert!(close_if_due(&conn, &pending, Phase::Running, 130).unwrap());
        assert_eq!(
            store::get(&conn, pending.id).unwrap().unwrap().state,
            RaidState::Cancelled
        );

        let final_raid = store::reserve(&conn, new_raid(0, true)).unwrap().unwrap();
        store::attach_message(&conn, final_raid.id, 30).unwrap();
        let posted = store::get(&conn, final_raid.id).unwrap().unwrap();
        assert!(!close_if_due(&conn, &posted, Phase::Final, 450).unwrap());
        assert!(close_if_due(&conn, &posted, Phase::Off, 470).unwrap());
        let ended = store::get(&conn, final_raid.id).unwrap().unwrap();
        assert_eq!(ended.state, RaidState::Lost);
        assert_eq!(ended.finished_at, Some(460));
    }
}
