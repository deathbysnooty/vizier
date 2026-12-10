//! Mystery Joker cards and The Snap. OWNER: the gameplay agent.
//! The two tables below are a CONTRACT the stats page reads: keep their columns.

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_cards (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id INTEGER NOT NULL, card TEXT NOT NULL, got_ts INTEGER NOT NULL,
        used_ts INTEGER, drop_id INTEGER);
    CREATE INDEX IF NOT EXISTS dd_cards_user ON dd_cards (user_id);
    CREATE TABLE IF NOT EXISTS dd_snaps (
        id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, ts INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS dd_snaps_user ON dd_snaps (user_id);
    CREATE TABLE IF NOT EXISTS dd_card_drop (
        id INTEGER PRIMARY KEY AUTOINCREMENT, channel_id INTEGER NOT NULL,
        started_at INTEGER NOT NULL, message_id INTEGER, deadline INTEGER, closed_at INTEGER,
        winner INTEGER, reveal TEXT, earned INTEGER NOT NULL DEFAULT 0, reported_at INTEGER,
        next_report_at INTEGER NOT NULL DEFAULT 0);
    CREATE UNIQUE INDEX IF NOT EXISTS dd_card_one_drop ON dd_card_drop ((1)) WHERE closed_at IS NULL;
    CREATE TABLE IF NOT EXISTS dd_card_clock (
        id INTEGER PRIMARY KEY CHECK (id=1), next_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS dd_snap_post (
        snap_id INTEGER PRIMARY KEY, channel_id INTEGER NOT NULL, message_id INTEGER,
        next_report_at INTEGER NOT NULL DEFAULT 0);
";

use std::time::Duration;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serenity::all::{
    ButtonStyle, ComponentInteraction, Context, CreateActionRow, CreateAllowedMentions,
    CreateAttachment, CreateButton, CreateMessage, EditMessage, Nonce,
};
use tokio::sync::Mutex;

use super::super::control;
use super::{Joker, Phase, art, entry, raid, score, squad, stones};

const OPEN_SECONDS: i64 = 2 * 60;
const GRAB_COOLDOWN: i64 = 30 * 60;
const HOLD_LIMIT: i64 = 3;
const CHAI_DURATION: i64 = 6 * 3600;
const RETRY_SECONDS: i64 = 2 * 60;
const REPORT_WINDOW: i64 = 24 * 3600;
pub(super) const GRAB_PREFIX: &str = "dd:stone:grab:";

static CARD_POSTS: Mutex<()> = Mutex::const_new(());
static SNAP_POSTS: Mutex<()> = Mutex::const_new(());

#[derive(Debug, PartialEq, Eq)]
enum Grab {
    Closed,
    Cooldown,
    Full,
    Won(Joker),
}

#[derive(Clone, Copy)]
struct DropPost {
    id: i64,
    channel: u64,
    message: u64,
    winner: Option<u64>,
    card: Option<Joker>,
    earned: i64,
}

pub(super) fn held(conn: &Connection, user: u64) -> rusqlite::Result<Vec<Joker>> {
    let mut stmt =
        conn.prepare("SELECT card FROM dd_cards WHERE user_id=?1 AND used_ts IS NULL ORDER BY id")?;
    let keys = stmt.query_map([user as i64], |row| row.get::<_, String>(0))?;
    keys.map(|key| Joker::from_key(&key?).ok_or(rusqlite::Error::InvalidQuery))
        .collect()
}

/// One matching card is spent at a time, oldest first.
pub(super) fn spend(
    conn: &Connection,
    user: u64,
    card: Joker,
    now: i64,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "UPDATE dd_cards SET used_ts=?3
         WHERE id=(SELECT id FROM dd_cards WHERE user_id=?1 AND card=?2 AND used_ts IS NULL ORDER BY id LIMIT 1)
         RETURNING id",
        params![user as i64, card.key(), now],
        |row| row.get(0),
    )
    .optional()
}

pub(super) fn refund(conn: &Connection, card: Option<i64>) -> rusqlite::Result<()> {
    if let Some(card) = card {
        conn.execute("UPDATE dd_cards SET used_ts=NULL WHERE id=?1", [card])?;
    }
    Ok(())
}

pub(super) fn chai_until(conn: &Connection, user: u64, now: i64) -> rusqlite::Result<Option<i64>> {
    let used: Option<i64> = conn.query_row(
        "SELECT MAX(used_ts) FROM dd_cards WHERE user_id=?1 AND card=?2",
        params![user as i64, Joker::ChaiBreak.key()],
        |row| row.get(0),
    )?;
    Ok(used
        .map(|ts| ts + CHAI_DURATION)
        .filter(|until| *until > now))
}

pub(super) fn use_chai(conn: &mut Connection, user: u64, now: i64) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    let used =
        chai_until(&tx, user, now)?.is_none() && spend(&tx, user, Joker::ChaiBreak, now)?.is_some();
    tx.commit()?;
    Ok(used)
}

pub(super) fn has_snapped(conn: &Connection, user: u64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dd_snaps WHERE user_id=?1)",
        [user as i64],
        |row| row.get(0),
    )
}

/// Called in the same transaction that acquires the sixth Stone and scatters it.
pub(super) fn record_snap(
    conn: &Connection,
    user: u64,
    squad_id: Option<i64>,
    ts: i64,
    channel: u64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dd_snaps (user_id,ts) VALUES (?1,?2)",
        params![user as i64, ts],
    )?;
    let snap = conn.last_insert_rowid();
    score::add(
        conn,
        user,
        squad_id,
        score::Kind::Snap,
        300,
        ts,
        &format!("snap:{snap}"),
    )?;
    conn.execute(
        "INSERT INTO dd_snap_post (snap_id,channel_id) VALUES (?1,?2)",
        params![snap, super::channel().unwrap_or(channel) as i64],
    )?;
    raid::queue_snap_release(conn)
}

fn card_slot(slot: usize) -> Joker {
    Joker::ALL[slot]
}

fn grab(
    conn: &mut Connection,
    drop: i64,
    channel: u64,
    message: u64,
    user: u64,
    clicked_at: i64,
    draw: impl FnOnce() -> Joker,
) -> rusqlite::Result<Grab> {
    let tx = conn.transaction()?;
    let open: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM dd_card_drop WHERE id=?1 AND channel_id=?2 AND message_id=?3
                       AND closed_at IS NULL AND deadline > ?4)",
        params![drop, channel as i64, message as i64, clicked_at],
        |row| row.get(0),
    )?;
    if !open {
        return Ok(Grab::Closed);
    }
    let (last, count): (Option<i64>, i64) = tx.query_row(
        "SELECT MAX(got_ts), COUNT(*) FILTER(WHERE used_ts IS NULL OR EXISTS (
            SELECT 1 FROM dd_stone_round WHERE closed_at IS NULL AND message_id IS NULL
              AND dd_cards.id IN (challenger_jio,holder_jio,restart_card)
         )) FROM dd_cards WHERE user_id=?1",
        [user as i64],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if count >= HOLD_LIMIT {
        return Ok(Grab::Full);
    }
    if last.is_some_and(|last| last > clicked_at - GRAB_COOLDOWN) {
        return Ok(Grab::Cooldown);
    }
    let card = draw();
    let trap = card == Joker::Huang;
    tx.execute(
        "INSERT INTO dd_cards (user_id,card,got_ts,used_ts,drop_id) VALUES (?1,?2,?3,?4,?5)",
        params![
            user as i64,
            card.key(),
            clicked_at,
            trap.then_some(clicked_at),
            drop
        ],
    )?;
    let dedupe = format!("card:grab:{drop}");
    score::add(
        &tx,
        user,
        squad::playing_id(&tx, user, super::squads_enabled())?,
        if trap {
            score::Kind::Huang
        } else {
            score::Kind::Card
        },
        if trap { -25 } else { 10 },
        clicked_at,
        &dedupe,
    )?;
    let earned = score::paid(&tx, &dedupe)?;
    tx.execute(
        "UPDATE dd_card_drop SET closed_at=?1,winner=?2,reveal=?3,earned=?4 WHERE id=?5",
        params![clicked_at, user as i64, card.key(), earned, drop],
    )?;
    tx.commit()?;
    Ok(Grab::Won(card))
}

fn due(conn: &Connection, now: i64) -> rusqlite::Result<bool> {
    let active: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dd_card_drop WHERE closed_at IS NULL)",
        [],
        |row| row.get(0),
    )?;
    if active || !stones::awake(now) {
        return Ok(false);
    }
    let next = conn
        .query_row("SELECT next_at FROM dd_card_clock WHERE id=1", [], |row| {
            row.get::<_, i64>(0)
        })
        .optional()?;
    if let Some(next) = next {
        return Ok(now >= next);
    }
    set_next(conn, schedule(now))?;
    Ok(false)
}

fn schedule(now: i64) -> i64 {
    let centre = control::number("VIZIER_DOOMSDAY_CARD_EVERY_MINS", 150).clamp(1, 1440) as i64 * 60;
    stones::next_drop(
        now,
        rand::random_range(centre * 2 / 3..=centre * 4 / 3),
        rand::random_range(0..=centre.min(3600)),
    )
}

fn set_next(conn: &Connection, next: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dd_card_clock (id,next_at) VALUES (1,?1)
         ON CONFLICT(id) DO UPDATE SET next_at=excluded.next_at",
        [next],
    )?;
    Ok(())
}

fn reserve(conn: &mut Connection, channel: u64, now: i64) -> rusqlite::Result<Option<i64>> {
    let tx = conn.transaction()?;
    if !due(&tx, now)? {
        tx.commit()?;
        return Ok(None);
    }
    tx.execute(
        "INSERT INTO dd_card_drop (channel_id,started_at) VALUES (?1,?2)",
        params![channel as i64, now],
    )?;
    let id = tx.last_insert_rowid();
    set_next(&tx, schedule(now))?;
    tx.commit()?;
    Ok(Some(id))
}

fn expire(conn: &mut Connection, now: i64, close_now: bool) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let stale = tx.execute(
        "DELETE FROM dd_card_drop WHERE message_id IS NULL AND started_at<=?1",
        [now - RETRY_SECONDS],
    )?;
    if stale > 0 {
        set_next(&tx, now)?;
    }
    tx.execute(
        "UPDATE dd_card_drop SET closed_at=?1
         WHERE closed_at IS NULL AND message_id IS NOT NULL AND (deadline<=?1 OR ?2)",
        params![now, close_now],
    )?;
    tx.commit()
}

fn pending(conn: &Connection, now: i64) -> rusqlite::Result<Vec<DropPost>> {
    let mut stmt = conn.prepare(
        "SELECT id,channel_id,message_id,winner,reveal,earned FROM dd_card_drop
         WHERE closed_at IS NOT NULL AND message_id IS NOT NULL AND reported_at IS NULL
               AND next_report_at<=?1 AND closed_at>=?2 ORDER BY id",
    )?;
    stmt.query_map([now, now - REPORT_WINDOW], |row| {
        Ok(DropPost {
            id: row.get(0)?,
            channel: row.get::<_, i64>(1)? as u64,
            message: row.get::<_, i64>(2)? as u64,
            winner: row.get::<_, Option<i64>>(3)?.map(|user| user as u64),
            card: row
                .get::<_, Option<String>>(4)?
                .as_deref()
                .and_then(Joker::from_key),
            earned: row.get(5)?,
        })
    })?
    .collect()
}

fn with_db<T>(work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Option<T> {
    let mut conn = super::db()?.lock();
    match work(&mut conn) {
        Ok(result) => Some(result),
        Err(err) => {
            tracing::warn!(%err, "doomsday cards: database operation failed");
            None
        }
    }
}

async fn flip(ctx: &Context, post: DropPost) -> bool {
    let mut edit = EditMessage::new()
        .remove_all_attachments()
        .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])])
        .allowed_mentions(CreateAllowedMentions::new());
    if let (Some(winner), Some(card)) = (post.winner, post.card) {
        let points = match post.earned {
            n if n < 0 => String::new(),
            0 => " Daily cap reached.".to_owned(),
            n => format!(" **{n:+}** Doomsday points."),
        };
        edit = edit.content(format!(
            "{} <@{winner}> flipped **{}**!\n{}{points}",
            card.emoji(),
            card.name(),
            card.effect(),
        ));
        if stones::can_attach(ctx, post.channel) {
            let profile = entry::profile(ctx, winner, None).await;
            if let Ok(Some(png)) =
                tokio::task::spawn_blocking(move || art::card_reveal(card, &profile)).await
            {
                edit = edit.new_attachment(CreateAttachment::bytes(png, "mystery-reveal.png"));
            }
        }
    } else {
        edit = edit.content("⌛ **Mystery card gone.** Catch the next one!");
    }
    stones::edit(ctx, post.channel, post.message, edit).await
}

async fn publish_cards(ctx: &Context) {
    let Ok(_posts) = CARD_POSTS.try_lock() else {
        return;
    };
    let now = Utc::now().timestamp();
    let Some(posts) = with_db(|conn| pending(conn, now)) else {
        return;
    };
    for post in posts {
        let sent = flip(ctx, post).await;
        with_db(|conn| {
            conn.execute(
                "UPDATE dd_card_drop SET reported_at=?2,next_report_at=?3 WHERE id=?1",
                params![post.id, sent.then_some(now), now + RETRY_SECONDS],
            )
        });
    }
}

pub(super) async fn publish_snaps(ctx: &Context) {
    let Ok(_posts) = SNAP_POSTS.try_lock() else {
        return;
    };
    let now = Utc::now().timestamp();
    let Some(posts) = with_db(|conn| {
        let mut stmt = conn.prepare(
            "SELECT s.id,s.user_id,p.channel_id FROM dd_snaps s JOIN dd_snap_post p ON s.id=p.snap_id
             WHERE p.message_id IS NULL AND p.next_report_at<=?1 AND s.ts>=?2 ORDER BY s.id",
        )?;
        stmt.query_map([now, now - REPORT_WINDOW], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)? as u64,
                row.get::<_, i64>(2)? as u64,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    }) else {
        return;
    };
    for (snap, user, channel) in posts {
        let mut post = CreateMessage::new()
            .content(format!(
                "💥 **THE SNAP!** <@{user}> held all six Stones. **+300 points** and the **Snapper** badge.\nDoom's captured channels are being freed. The Stones have scattered. Watch for fresh riddles over the next day!"
            ))
            .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])])
            .allowed_mentions(CreateAllowedMentions::new())
            .nonce(Nonce::String(format!("ddsnap{snap:x}")))
            .enforce_nonce(true);
        if stones::can_attach(ctx, channel) {
            let profile = entry::profile(ctx, user, None).await;
            if let Ok(Some(png)) = tokio::task::spawn_blocking(move || art::snap(&profile)).await {
                post = post.add_file(CreateAttachment::bytes(png, "the-snap.png"));
            }
        }
        let sent = stones::send(ctx, channel, post).await;
        with_db(|conn| {
            conn.execute(
                "UPDATE dd_snap_post SET message_id=?2,next_report_at=?3 WHERE snap_id=?1",
                params![snap, sent.map(|m| m.id.get() as i64), now + RETRY_SECONDS],
            )
        });
    }
}

fn mark_drop_posted(
    conn: &Connection,
    id: i64,
    channel: u64,
    message: u64,
    posted_at: i64,
) -> rusqlite::Result<bool> {
    conn.execute(
        "UPDATE dd_card_drop SET message_id=?3,deadline=?4
         WHERE id=?1 AND channel_id=?2 AND message_id IS NULL
           AND started_at<=?5 AND started_at>?5-?6",
        params![
            id,
            channel as i64,
            message as i64,
            posted_at + OPEN_SECONDS,
            posted_at,
            RETRY_SECONDS
        ],
    )?;
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dd_card_drop WHERE id=?1 AND channel_id=?2 AND message_id=?3)",
        params![id, channel as i64, message as i64],
        |row| row.get(0),
    )
}

pub(super) fn grab_response(ctx: &Context, c: &ComponentInteraction, drop: i64) -> String {
    let now = Utc::now().timestamp();
    if c.user.bot
        || super::phase(now) != Phase::Running
        || c.guild_id
            .is_none_or(|id| super::event_guild(ctx) != Some(id))
    {
        return "Mystery cards are closed.".into();
    }
    let result = with_db(|conn| {
        let channel = c.channel_id.get();
        let message = c.message.id.get();
        // Discord supplies the bot-authored source message for a component click.
        // A fast tap can bind it while the original HTTP response is still in flight.
        if c.message.author.id != ctx.cache.current_user().id
            || !mark_drop_posted(
                conn,
                drop,
                channel,
                message,
                c.message.timestamp.unix_timestamp(),
            )?
        {
            return Ok(Grab::Closed);
        }
        let clicked_at = c.id.created_at().unix_timestamp();
        grab(
            conn,
            drop,
            channel,
            message,
            c.user.id.get(),
            clicked_at,
            || card_slot(rand::random_range(0..Joker::ALL.len())),
        )
    });
    match result {
        Some(Grab::Won(card)) => {
            let ctx = ctx.clone();
            tokio::spawn(async move { publish_cards(&ctx).await });
            format!("You flipped {} **{}**!", card.emoji(), card.name())
        }
        Some(Grab::Closed) => "This card is already gone.".into(),
        Some(Grab::Cooldown) => "Ek minute! You can grab one card every 30 minutes.".into(),
        Some(Grab::Full) => "You hold 3 cards. Use one first!".into(),
        None => "Couldn't grab that card. Try again?".into(),
    }
}

pub(super) async fn tick(ctx: &Context, now: i64) {
    let phase = super::phase(now);
    if with_db(|conn| expire(conn, now, phase != Phase::Running)).is_none() {
        return;
    }
    publish_cards(ctx).await;
    publish_snaps(ctx).await;
    let can_open =
        |now| super::phase(now) == Phase::Running && now + OPEN_SECONDS < super::final_at();
    if !can_open(now) || with_db(|conn| due(conn, now)) != Some(true) {
        return;
    }
    let Some(channel) = stones::drop_channel(ctx, now, true).await else {
        return;
    };
    let now = Utc::now().timestamp();
    if !can_open(now) {
        return;
    }
    let Some(drop) = with_db(|conn| reserve(conn, channel, now)).flatten() else {
        return;
    };
    let mut post = CreateMessage::new()
        .content("🎁 **Mystery card!** First grab wins. Gone in **2 min**.")
        .components(vec![CreateActionRow::Buttons(vec![
            CreateButton::new(format!("{GRAB_PREFIX}{drop}"))
                .label("Grab")
                .emoji('🎁')
                .style(ButtonStyle::Success),
        ])])
        .allowed_mentions(CreateAllowedMentions::new())
        .nonce(Nonce::String(format!("ddcard{drop:x}")))
        .enforce_nonce(true);
    if stones::can_attach(ctx, channel)
        && let Ok(Some(png)) = tokio::task::spawn_blocking(|| art::card_back(OPEN_SECONDS)).await
    {
        post = post.add_file(CreateAttachment::bytes(png, "mystery-card.png"));
    }
    if let Some(message) = stones::send(ctx, channel, post).await
        && with_db(|conn| {
            mark_drop_posted(
                conn,
                drop,
                channel,
                message.id.get(),
                message.timestamp.unix_timestamp(),
            )
        }) == Some(true)
    {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(OPEN_SECONDS as u64)).await;
            let now = Utc::now().timestamp();
            with_db(|conn| expire(conn, now, false));
            publish_cards(&ctx).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: u64 = 11;
    const MESSAGE: u64 = 22;
    const USER: u64 = 33;
    const START: i64 = 1_797_156_000;

    fn drop(conn: &Connection, started: i64) -> i64 {
        conn.execute(
            "INSERT INTO dd_card_drop (channel_id,started_at) VALUES (?1,?2)",
            params![CHANNEL as i64, started],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        assert!(mark_drop_posted(conn, id, CHANNEL, MESSAGE, started).unwrap());
        id
    }

    fn take(conn: &mut Connection, id: i64, ts: i64, card: Joker) -> Grab {
        grab(conn, id, CHANNEL, MESSAGE, USER, ts, || card).unwrap()
    }

    #[test]
    fn five_equal_draw_slots_include_the_trap_once() {
        let slots = (0..Joker::ALL.len()).map(card_slot).collect::<Vec<_>>();
        for joker in Joker::ALL {
            assert_eq!(slots.iter().filter(|card| **card == joker).count(), 1);
        }
    }

    #[test]
    fn first_grab_closes_the_drop_and_cooldown_applies_across_drops() {
        let mut conn = super::super::memory();
        let first = drop(&conn, START);
        assert_eq!(
            take(&mut conn, first, START, Joker::ChaiBreak),
            Grab::Won(Joker::ChaiBreak)
        );
        assert_eq!(
            grab(&mut conn, first, CHANNEL, MESSAGE, USER + 1, START, || {
                Joker::Huang
            })
            .unwrap(),
            Grab::Closed
        );
        assert_eq!(pending(&conn, START).unwrap()[0].earned, 10);

        let second = drop(&conn, START + GRAB_COOLDOWN - 1);
        assert_eq!(
            take(&mut conn, second, START + GRAB_COOLDOWN - 1, Joker::Huang),
            Grab::Cooldown
        );
        assert_eq!(
            grab(
                &mut conn,
                second,
                CHANNEL,
                MESSAGE + 1,
                USER,
                START + GRAB_COOLDOWN,
                || Joker::ChaiBreak
            )
            .unwrap(),
            Grab::Closed
        );
        assert_eq!(
            take(&mut conn, second, START + GRAB_COOLDOWN, Joker::ChaiBreak),
            Grab::Won(Joker::ChaiBreak)
        );

        let third = drop(&conn, START + 2 * GRAB_COOLDOWN);
        assert_eq!(
            take(
                &mut conn,
                third,
                START + 2 * GRAB_COOLDOWN + OPEN_SECONDS,
                Joker::Huang
            ),
            Grab::Closed
        );
        expire(&mut conn, START + 2 * GRAB_COOLDOWN + OPEN_SECONDS, false).unwrap();
        assert!(
            pending(&conn, START + 2 * GRAB_COOLDOWN + OPEN_SECONDS).unwrap()[2]
                .winner
                .is_none()
        );
    }

    #[test]
    fn a_full_hand_leaves_the_drop_for_another_member_or_a_later_tap() {
        let mut conn = super::super::memory();
        for index in 0..HOLD_LIMIT {
            let now = START + index * GRAB_COOLDOWN;
            let id = drop(&conn, now);
            assert_eq!(
                take(&mut conn, id, now, Joker::ChaiBreak),
                Grab::Won(Joker::ChaiBreak)
            );
        }
        let now = START + HOLD_LIMIT * GRAB_COOLDOWN;
        let fourth = drop(&conn, now);
        assert_eq!(take(&mut conn, fourth, now, Joker::Huang), Grab::Full);
        assert_eq!(held(&conn, USER).unwrap().len(), HOLD_LIMIT as usize);
        assert!(use_chai(&mut conn, USER, now).unwrap());
        assert!(!use_chai(&mut conn, USER, now).unwrap());
        assert_eq!(
            take(&mut conn, fourth, now, Joker::MummyKaPhone),
            Grab::Won(Joker::MummyKaPhone)
        );
        assert_eq!(held(&conn, USER).unwrap().len(), HOLD_LIMIT as usize);
        assert_eq!(
            chai_until(&conn, USER, now + CHAI_DURATION - 1).unwrap(),
            Some(now + CHAI_DURATION)
        );
        assert_eq!(chai_until(&conn, USER, now + CHAI_DURATION).unwrap(), None);
    }

    #[test]
    fn huang_is_a_negative_row_a_public_reveal_and_never_held() {
        let mut conn = super::super::memory();
        score::add(&conn, USER, None, score::Kind::Damage, 600, START, "capped").unwrap();
        let id = drop(&conn, START);
        assert_eq!(
            take(&mut conn, id, START, Joker::Huang),
            Grab::Won(Joker::Huang)
        );
        assert_eq!(score::member_total(&conn, USER).unwrap(), 575);
        assert!(held(&conn, USER).unwrap().is_empty());
        assert_eq!(pending(&conn, START).unwrap()[0].card, Some(Joker::Huang));
        assert_eq!(pending(&conn, START).unwrap()[0].earned, -25);
        assert!(spend(&conn, USER, Joker::Huang, START).unwrap().is_none());
    }
}
