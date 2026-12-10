//! Doomsday's Stone drops, chat trivia, Clashes and daily holding points.

use std::sync::LazyLock;
use std::time::Duration;

use chrono::Utc;
use rand::seq::IndexedRandom;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serenity::all::{
    ChannelId, ChannelType, ComponentInteraction, Context, CreateActionRow, CreateAllowedMentions,
    CreateAttachment, CreateButton, CreateMessage, EditInteractionResponse, EditMessage, Guild,
    GuildChannel, GuildId, Message, MessageId, PermissionOverwriteType, Permissions, UserId,
};

use super::super::{allowed_channels, control, frog_answer, house, msglog, points, stats, weekly};
use super::{Phase, Stone, art, entry, score, squad};

const PREFIX: &str = "dd:stone:";
const DROP_SECONDS: i64 = 5 * 60;
const CLASH_SECONDS: i64 = 3 * 60;
const SETTLE_SECONDS: i64 = 2;
const SETTLE_MS: i64 = SETTLE_SECONDS * 1000;
const CLASH_COOLDOWN: i64 = 60 * 60;
const CLASH_DAILY_LIMIT: i64 = 3;
const POST_TIMEOUT: i64 = 20;
const POST_RETRY_SECONDS: i64 = 2 * 60;
const PLAY_PERMISSIONS: Permissions = Permissions::VIEW_CHANNEL
    .union(Permissions::READ_MESSAGE_HISTORY)
    .union(Permissions::SEND_MESSAGES);

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_stone_holding (
        stone TEXT PRIMARY KEY,
        holder INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS dd_stone_clock (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        next_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS dd_stone_round (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        channel_id INTEGER NOT NULL,
        stone TEXT,
        riddle TEXT NOT NULL,
        started_at INTEGER NOT NULL,
        message_id INTEGER,
        opened_at_ms INTEGER,
        deadline_ms INTEGER,
        closed_at INTEGER,
        challenger INTEGER,
        holder INTEGER,
        challenger_squad_id INTEGER,
        holder_squad_id INTEGER,
        token_id INTEGER UNIQUE,
        first_correct_by INTEGER,
        first_correct_for INTEGER,
        first_correct_squad_id INTEGER,
        first_correct_at_ms INTEGER,
        winner INTEGER
    );
    CREATE UNIQUE INDEX IF NOT EXISTS dd_stone_one_drop ON dd_stone_round ((1))
        WHERE closed_at IS NULL AND challenger IS NULL;
    CREATE UNIQUE INDEX IF NOT EXISTS dd_stone_one_clash ON dd_stone_round (stone)
        WHERE closed_at IS NULL AND challenger IS NOT NULL;
";

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    for field in [
        "challenger_squad_id",
        "holder_squad_id",
        "first_correct_for",
        "first_correct_squad_id",
    ] {
        let present: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('dd_stone_round') WHERE name = ?1)",
            [field],
            |row| row.get(0),
        )?;
        if !present {
            tx.execute(
                &format!("ALTER TABLE dd_stone_round ADD COLUMN {field} INTEGER"),
                [],
            )?;
        }
    }
    tx.commit()
}

#[derive(Clone, Copy, Debug)]
struct Clash {
    challenger: u64,
    holder: u64,
    challenger_squad_id: Option<i64>,
    holder_squad_id: Option<i64>,
}

impl Clash {
    fn player_for(self, conn: &Connection, user: u64) -> rusqlite::Result<Option<u64>> {
        if user == self.challenger || user == self.holder {
            return Ok(Some(user));
        }
        let Some(squad_id) = squad::id_of(conn, user)? else {
            return Ok(None);
        };
        for (player, side) in [
            (self.holder, self.holder_squad_id),
            (self.challenger, self.challenger_squad_id),
        ] {
            if side == Some(squad_id) && squad::id_of(conn, player)? == side {
                return Ok(Some(player));
            }
        }
        Ok(None)
    }

    fn has_squads(self) -> bool {
        self.challenger_squad_id.is_some() || self.holder_squad_id.is_some()
    }
}

#[derive(Clone, Copy, Debug)]
struct CorrectAnswer {
    answerer: u64,
    player: u64,
    at_ms: i64,
    squad_id: Option<i64>,
}

#[derive(Clone, Debug)]
struct Round {
    id: i64,
    channel: u64,
    stone: Option<Stone>,
    riddle: String,
    post: Option<u64>,
    opened_at_ms: Option<i64>,
    deadline_ms: Option<i64>,
    clash: Option<Clash>,
    first_correct: Option<CorrectAnswer>,
}

impl Round {
    fn duration(&self) -> i64 {
        if self.clash.is_some() {
            CLASH_SECONDS
        } else {
            DROP_SECONDS
        }
    }

    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let stone: Option<String> = row.get("stone")?;
        let challenger: Option<i64> = row.get("challenger")?;
        let first_correct_by: Option<i64> = row.get("first_correct_by")?;
        Ok(Self {
            id: row.get("id")?,
            channel: row.get::<_, i64>("channel_id")? as u64,
            stone: stone.as_deref().and_then(Stone::from_key),
            riddle: row.get("riddle")?,
            post: row.get::<_, Option<i64>>("message_id")?.map(|id| id as u64),
            opened_at_ms: row.get("opened_at_ms")?,
            deadline_ms: row.get("deadline_ms")?,
            clash: challenger
                .map(|challenger| {
                    Ok::<_, rusqlite::Error>(Clash {
                        challenger: challenger as u64,
                        holder: row.get::<_, i64>("holder")? as u64,
                        challenger_squad_id: row.get("challenger_squad_id")?,
                        holder_squad_id: row.get("holder_squad_id")?,
                    })
                })
                .transpose()?,
            first_correct: first_correct_by
                .map(|user| {
                    Ok::<_, rusqlite::Error>(CorrectAnswer {
                        answerer: user as u64,
                        player: row
                            .get::<_, Option<i64>>("first_correct_for")?
                            .unwrap_or(user) as u64,
                        at_ms: row.get("first_correct_at_ms")?,
                        squad_id: row.get("first_correct_squad_id")?,
                    })
                })
                .transpose()?,
        })
    }
}

#[derive(Debug)]
struct Outcome {
    round: Round,
    winner: Option<u64>,
}

static BANK: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    include_str!("stones_bank.txt")
        .lines()
        .filter(|line| !line.is_empty())
        .collect()
});

fn question(riddle: &str) -> &str {
    riddle.split('|').next().unwrap_or_default()
}

fn correct(riddle: &str, guess: &str) -> bool {
    guess.len() <= 160
        && riddle
            .split('|')
            .skip(1)
            .any(|answer| frog_answer::matches_one(guess, answer))
}

fn next_riddle(conn: &Connection, stone: Option<Stone>) -> rusqlite::Result<&'static str> {
    let mut stmt = conn.prepare("SELECT riddle FROM dd_stone_round WHERE message_id IS NOT NULL OR closed_at IS NULL ORDER BY id DESC LIMIT 60")?;
    let recent = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    BANK.iter()
        .copied()
        .filter(|line| {
            !recent.iter().any(|past| past == line)
                && stone
                    .is_none_or(|stone| !correct(line, stone.name()) && !correct(line, stone.key()))
        })
        .collect::<Vec<_>>()
        .choose(&mut rand::rng())
        .copied()
        .ok_or(rusqlite::Error::InvalidQuery)
}

fn with_db<T>(work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Option<T> {
    let mut conn = super::db()?.lock();
    match work(&mut conn) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(%err, "doomsday stones: database operation failed");
            None
        }
    }
}

fn current_holder(conn: &Connection, stone: Stone) -> rusqlite::Result<Option<u64>> {
    conn.query_row(
        "SELECT holder FROM dd_stone_holding WHERE stone = ?1",
        [stone.key()],
        |r| Ok(r.get::<_, i64>(0)? as u64),
    )
    .optional()
}

/// Who holds each Stone now (None = still unclaimed / in the wild).
pub fn holders(conn: &Connection) -> rusqlite::Result<Vec<(Stone, Option<u64>)>> {
    Stone::ALL
        .into_iter()
        .map(|stone| Ok((stone, current_holder(conn, stone)?)))
        .collect()
}

fn find_round(conn: &Connection, id: i64) -> rusqlite::Result<Round> {
    conn.query_row(
        "SELECT * FROM dd_stone_round WHERE id = ?1",
        [id],
        Round::read,
    )
}

fn active_rounds(conn: &Connection, channel: Option<u64>) -> rusqlite::Result<Vec<Round>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM dd_stone_round WHERE closed_at IS NULL AND message_id IS NOT NULL
         AND (?1 IS NULL OR channel_id = ?1) ORDER BY id",
    )?;
    stmt.query_map([channel.map(|id| id as i64)], Round::read)?
        .collect()
}

fn awake(now: i64) -> bool {
    matches!(points::ist_hour(now), 0 | 10..=23)
}

fn can_open(now: i64, duration: i64) -> bool {
    super::phase(now) == Phase::Running
        && now + duration + SETTLE_SECONDS + POST_TIMEOUT < super::final_at()
}

fn next_drop(now: i64, delay: i64, morning_jitter: i64) -> i64 {
    let due = now + delay;
    if awake(due) {
        return due;
    }
    let day = points::ist_day_start(&points::ist_day(due)).unwrap_or(due);
    day + 10 * 60 * 60 + morning_jitter
}

fn schedule_drop(now: i64) -> i64 {
    let minutes = control::number("VIZIER_DOOMSDAY_STONE_EVERY_MINS", 180).clamp(1, 1440) as i64;
    let center = minutes * 60;
    next_drop(
        now,
        rand::random_range(center * 2 / 3..=center * 4 / 3),
        rand::random_range(0..=center.min(3600)),
    )
}

fn set_next(conn: &Connection, next: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dd_stone_clock (id, next_at) VALUES (1, ?1)
         ON CONFLICT (id) DO UPDATE SET next_at = excluded.next_at",
        [next],
    )?;
    Ok(())
}

fn drop_due(conn: &Connection, now: i64) -> rusqlite::Result<bool> {
    let next = conn
        .query_row("SELECT next_at FROM dd_stone_clock WHERE id = 1", [], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?;
    let Some(next) = next else {
        set_next(conn, schedule_drop(now))?;
        return Ok(false);
    };
    let active: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dd_stone_round WHERE challenger IS NULL AND closed_at IS NULL)",
        [], |r| r.get(0),
    )?;
    Ok(!active && awake(now) && now >= next)
}

fn reserve_drop(conn: &mut Connection, channel: u64, now: i64) -> rusqlite::Result<Option<Round>> {
    let tx = conn.transaction()?;
    if !drop_due(&tx, now)? {
        tx.commit()?;
        return Ok(None);
    }
    let wild: Vec<_> = holders(&tx)?
        .into_iter()
        .filter_map(|(stone, holder)| holder.is_none().then_some(stone))
        .collect();
    let stone = wild.choose(&mut rand::rng()).copied();
    tx.execute(
        "INSERT INTO dd_stone_round (channel_id, stone, riddle, started_at) VALUES (?1, ?2, ?3, ?4)",
        params![channel as i64, stone.map(Stone::key), next_riddle(&tx, stone)?, now],
    )?;
    let round = find_round(&tx, tx.last_insert_rowid())?;
    set_next(&tx, schedule_drop(now))?;
    tx.commit()?;
    Ok(Some(round))
}

fn close_round(conn: &Connection, id: i64, winner: Option<u64>, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE dd_stone_round SET closed_at = ?1, winner = ?2 WHERE id = ?3",
        params![now, winner.map(|id| id as i64), id],
    )?;
    Ok(())
}

fn claim(conn: &Connection, round: &Round, answer: CorrectAnswer) -> rusqlite::Result<()> {
    if let Some(stone) = round.stone {
        conn.execute(
            "INSERT INTO dd_stone_holding (stone, holder) VALUES (?1, ?2)",
            params![stone.key(), answer.player as i64],
        )?;
        score::add(
            conn,
            answer.player,
            answer.squad_id,
            score::Kind::StoneClaim,
            25,
            answer.at_ms / 1000,
            &format!("stone:claim:{}", round.id),
        )?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Challenge {
    Holder(u64),
    Gone,
    OwnStone,
    SquadStone,
    Busy,
    Cooldown,
    DailyLimit,
    NeedToken,
}

impl Challenge {
    fn message(self) -> &'static str {
        match self {
            Self::Holder(_) => "Clash posted!",
            Self::Gone => "This Stone has changed hands. Try its current holder.",
            Self::OwnStone => "You already hold this Stone.",
            Self::SquadStone => "Your squadmate already holds this Stone.",
            Self::Busy => "A Clash for this Stone is already live.",
            Self::Cooldown => "Give this holder an hour between Clashes for this Stone.",
            Self::DailyLimit => "You've started all 3 of your Clashes for today.",
            Self::NeedToken => "You need an unused Clash token. Win one in the next trivia drop!",
        }
    }
}

#[derive(Clone, Copy)]
struct ChallengeTarget {
    stone: Stone,
    holder: Option<u64>,
    token: Option<i64>,
}

fn unused_token(conn: &Connection, user: u64, token: Option<i64>) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT d.id FROM dd_stone_round AS d
         WHERE d.stone IS NULL AND d.challenger IS NULL AND d.winner = ?1 AND (?2 IS NULL OR d.id = ?2)
         AND NOT EXISTS (SELECT 1 FROM dd_stone_round AS c WHERE c.token_id = d.id)
         ORDER BY d.id LIMIT 1",
        params![user as i64, token], |r| r.get(0),
    ).optional()
}

fn challenge_status(
    conn: &Connection,
    user: u64,
    target: ChallengeTarget,
    now: i64,
) -> rusqlite::Result<Challenge> {
    let Some(holder) = current_holder(conn, target.stone)?
        .filter(|h| target.holder.is_none_or(|expected| *h == expected))
    else {
        return Ok(Challenge::Gone);
    };
    if holder == user {
        return Ok(Challenge::OwnStone);
    }
    if let Some(squad_id) = squad::id_of(conn, user)?
        && squad::id_of(conn, holder)? == Some(squad_id)
    {
        return Ok(Challenge::SquadStone);
    }
    let (busy, cooldown): (bool, bool) = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dd_stone_round WHERE stone = ?1 AND challenger IS NOT NULL AND closed_at IS NULL),
                EXISTS (SELECT 1 FROM dd_stone_round WHERE stone = ?1 AND holder = ?2 AND started_at > ?3)",
        params![target.stone.key(), holder as i64, now - CLASH_COOLDOWN],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if busy {
        return Ok(Challenge::Busy);
    }
    if cooldown {
        return Ok(Challenge::Cooldown);
    }
    let today = points::ist_day_start(&points::ist_day(now)).unwrap_or(now);
    let starts: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dd_stone_round WHERE challenger = ?1 AND started_at >= ?2",
        params![user as i64, today],
        |r| r.get(0),
    )?;
    if starts >= CLASH_DAILY_LIMIT {
        return Ok(Challenge::DailyLimit);
    }
    let all_held = holders(conn)?.iter().all(|(_, holder)| holder.is_some());
    if (all_held || target.token.is_some()) && unused_token(conn, user, target.token)?.is_none() {
        return Ok(Challenge::NeedToken);
    }
    Ok(Challenge::Holder(holder))
}

fn reserve_clash(
    conn: &mut Connection,
    channel: u64,
    user: u64,
    target: ChallengeTarget,
    now: i64,
) -> rusqlite::Result<Result<Round, Challenge>> {
    let tx = conn.transaction()?;
    let status = challenge_status(&tx, user, target, now)?;
    let Challenge::Holder(holder) = status else {
        return Ok(Err(status));
    };
    let all_held = holders(&tx)?.iter().all(|(_, holder)| holder.is_some());
    let token = if all_held || target.token.is_some() {
        unused_token(&tx, user, target.token)?
    } else {
        None
    };
    tx.execute(
        "INSERT INTO dd_stone_round (
            channel_id, stone, riddle, started_at, challenger, holder, token_id, challenger_squad_id, holder_squad_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            channel as i64, target.stone.key(), next_riddle(&tx, Some(target.stone))?, now, user as i64, holder as i64,
            token, squad::id_of(&tx, user)?, squad::id_of(&tx, holder)?,
        ],
    )?;
    let round = find_round(&tx, tx.last_insert_rowid())?;
    tx.commit()?;
    Ok(Ok(round))
}

fn mark_posted(
    conn: &Connection,
    round: &Round,
    message: u64,
    opened_at_ms: i64,
) -> rusqlite::Result<bool> {
    let rows = conn.execute(
        "UPDATE dd_stone_round SET message_id = ?1, opened_at_ms = ?2, deadline_ms = ?3 WHERE id = ?4 AND message_id IS NULL",
        params![message as i64, opened_at_ms, opened_at_ms + round.duration() * 1000, round.id],
    )?;
    Ok(rows == 1)
}

fn abandon_unposted(conn: &mut Connection, round: &Round, retry_at: i64) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let removed = tx.execute(
        "DELETE FROM dd_stone_round WHERE id = ?1 AND message_id IS NULL",
        [round.id],
    )?;
    if removed != 0 && round.clash.is_none() {
        set_next(&tx, retry_at)?;
    }
    tx.commit()
}

struct Answer<'a> {
    channel: u64,
    message: u64,
    reply: Option<u64>,
    user: u64,
    text: &'a str,
    sent_at_ms: i64,
    now_ms: i64,
}

fn receive_answer(conn: &mut Connection, answer: Answer<'_>) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    let rounds = active_rounds(&tx, Some(answer.channel))?;
    let clash_reply = rounds
        .iter()
        .any(|round| round.clash.is_some() && round.post == answer.reply);
    for round in rounds {
        let (Some(post), Some(opened_at_ms), Some(deadline_ms)) =
            (round.post, round.opened_at_ms, round.deadline_ms)
        else {
            continue;
        };
        if answer.message <= post
            || !(opened_at_ms..deadline_ms).contains(&answer.sent_at_ms)
            || answer.now_ms >= deadline_ms + SETTLE_MS
        {
            continue;
        }

        let player = if let Some(clash) = round.clash {
            if answer.reply != Some(post) {
                continue;
            }
            let Some(player) = clash.player_for(&tx, answer.user)? else {
                continue;
            };
            player
        } else {
            if clash_reply {
                continue;
            }
            answer.user
        };

        if !correct(&round.riddle, answer.text) {
            return Ok(false);
        }
        // Gateway handlers may run out of order. Compare Discord's timestamps,
        // with a short settling window to give simultaneous answers a chance.
        if let Some(first) = round.first_correct {
            let holder_wins_tie = round
                .clash
                .is_some_and(|clash| player == clash.holder && first.player != clash.holder);
            if answer.now_ms >= first.at_ms + SETTLE_MS
                || answer.sent_at_ms > first.at_ms
                || (answer.sent_at_ms == first.at_ms && !holder_wins_tie)
            {
                return Ok(false);
            }
        }
        tx.execute(
            "UPDATE dd_stone_round
             SET first_correct_by = ?1, first_correct_for = ?2, first_correct_at_ms = ?3, first_correct_squad_id = ?4
             WHERE id = ?5",
            params![answer.user as i64, player as i64, answer.sent_at_ms, squad::id_of(&tx, player)?, round.id],
        )?;
        tx.commit()?;
        return Ok(true);
    }
    Ok(false)
}

fn finish_rounds(conn: &Connection, now_ms: i64) -> rusqlite::Result<Vec<Outcome>> {
    let mut outcomes = Vec::new();
    for round in active_rounds(conn, None)? {
        let Some(decided_at) = round.first_correct.map(|a| a.at_ms).or(round.deadline_ms) else {
            continue;
        };
        if now_ms < decided_at + SETTLE_MS {
            continue;
        }
        let score_at = decided_at / 1000;

        let winner = if let (Some(clash), Some(stone)) = (round.clash, round.stone) {
            if let Some(answer) = round.first_correct.filter(|a| a.player == clash.challenger) {
                let changed = conn.execute(
                    "UPDATE dd_stone_holding SET holder = ?1 WHERE stone = ?2 AND holder = ?3",
                    params![answer.player as i64, stone.key(), clash.holder as i64],
                )?;
                if changed != 1 {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                score::add(
                    conn,
                    answer.player,
                    answer.squad_id,
                    score::Kind::StoneSteal,
                    40,
                    score_at,
                    &format!("stone:steal:{}", round.id),
                )?;
                Some(answer.player)
            } else {
                Some(clash.holder)
            }
        } else if let Some(answer) = round.first_correct {
            claim(conn, &round, answer)?;
            Some(answer.player)
        } else {
            None
        };
        close_round(conn, round.id, winner, now_ms / 1000)?;
        outcomes.push(Outcome { round, winner });
    }
    Ok(outcomes)
}

fn pay_holdings(conn: &Connection, now: i64) -> rusqlite::Result<()> {
    let day = points::ist_day(now);
    for (stone, user) in holders(conn)? {
        if let Some(user) = user {
            score::add(
                conn,
                user,
                squad::id_of(conn, user)?,
                score::Kind::StoneHeld,
                10,
                now,
                &format!("stone:held:{}:{user}:{day}", stone.key()),
            )?;
        }
    }
    Ok(())
}

fn advance(conn: &mut Connection, now_ms: i64, pay: bool) -> rusqlite::Result<Vec<Outcome>> {
    let tx = conn.transaction()?;
    let now = now_ms / 1000;
    let stale_drop = tx.execute(
        "DELETE FROM dd_stone_round WHERE challenger IS NULL AND message_id IS NULL AND started_at <= ?1",
        [now - POST_RETRY_SECONDS],
    )?;
    if stale_drop != 0 {
        set_next(&tx, now)?;
    }
    tx.execute(
        "DELETE FROM dd_stone_round WHERE message_id IS NULL AND started_at <= ?1",
        [now - POST_RETRY_SECONDS],
    )?;
    let outcomes = finish_rounds(&tx, now_ms)?;
    if pay {
        pay_holdings(&tx, now)?;
    }
    tx.commit()?;
    Ok(outcomes)
}

fn channel_ok(
    channel: &GuildChannel,
    configured: Option<u64>,
    allowed: &[u64],
    hidden: &[u64],
) -> bool {
    let id = channel.id.get();
    matches!(channel.kind, ChannelType::Text | ChannelType::News)
        && !channel.nsfw
        && (configured == Some(id) || allowed.is_empty() || allowed.contains(&id))
        && !hidden.contains(&id)
        && !channel
            .parent_id
            .is_some_and(|parent| hidden.contains(&parent.get()))
        && !weekly::is_safe_corner(id, &channel.name)
}

fn everyone_permissions(guild: &Guild, channel: &GuildChannel) -> Permissions {
    let everyone = guild.id.everyone_role();
    let Some(role) = guild.roles.get(&everyone) else {
        return Permissions::empty();
    };
    if role.permissions.contains(Permissions::ADMINISTRATOR) {
        return Permissions::all();
    }
    channel
        .permission_overwrites
        .iter()
        .find(|overwrite| overwrite.kind == PermissionOverwriteType::Role(everyone))
        .map_or(role.permissions, |overwrite| {
            (role.permissions - overwrite.deny) | overwrite.allow
        })
}

fn bot_can(guild: &Guild, channel: &GuildChannel, bot: UserId, needed: Permissions) -> bool {
    guild
        .members
        .get(&bot)
        .is_none_or(|member| guild.user_permissions_in(channel, member).contains(needed))
}

fn can_attach(ctx: &Context, channel: u64) -> bool {
    let channel = ChannelId::new(channel);
    let bot = ctx.cache.current_user().id;
    ctx.cache.guilds().into_iter().all(|id| {
        ctx.cache.guild(id).is_none_or(|guild| {
            guild
                .channels
                .get(&channel)
                .is_none_or(|channel| bot_can(&guild, channel, bot, Permissions::ATTACH_FILES))
        })
    })
}

fn recent_channels(now: i64) -> rusqlite::Result<Vec<u64>> {
    let Some(db) = stats::db() else {
        return Ok(Vec::new());
    };
    let conn = db.lock();
    let since = now - 2 * 3600;
    let mut stmt = conn.prepare(
        "SELECT channel_id FROM msg_counts
         WHERE (day, hour) >= (?1, ?2) AND (day, hour) <= (?3, ?4)
         GROUP BY channel_id ORDER BY SUM(count) DESC, channel_id",
    )?;
    stmt.query_map(
        params![
            points::ist_day(since),
            points::ist_hour(since),
            points::ist_day(now),
            points::ist_hour(now)
        ],
        |r| Ok(r.get::<_, i64>(0)? as u64),
    )?
    .collect()
}

async fn recent_activity(now: i64) -> Vec<u64> {
    match tokio::task::spawn_blocking(move || recent_channels(now)).await {
        Ok(Ok(channels)) => channels,
        Ok(Err(err)) => {
            tracing::warn!(%err, "doomsday stones: could not read recent activity");
            Vec::new()
        }
        Err(err) => {
            tracing::warn!(%err, "doomsday stones: activity task failed");
            Vec::new()
        }
    }
}

async fn drop_channel(ctx: &Context, now: i64) -> Option<u64> {
    let activity = recent_activity(now).await;
    let configured = super::channel();
    let houses = house::common_room_ids(ctx);
    let allowed = allowed_channels();
    let hidden = msglog::never_logged();
    let bot = ctx.cache.current_user().id;
    let mut fallback = Vec::new();
    let mut active = Vec::new();
    let guild = ctx.cache.guild(super::event_guild(ctx)?)?;
    for channel in guild.channels.values().filter(|channel| {
        channel_ok(channel, configured, &allowed, &hidden)
            && bot_can(&guild, channel, bot, PLAY_PERMISSIONS)
    }) {
        let id = channel.id.get();
        let public_chat = everyone_permissions(&guild, channel).contains(PLAY_PERMISSIONS);
        // Configured rooms and common rooms may use member roles for access.
        let named = houses.contains(&id) || Some(id) == configured;
        if named {
            fallback.push(id);
        }
        if (public_chat || named)
            && let Some(rank) = activity.iter().position(|active| *active == id)
        {
            active.push((rank, id));
        }
    }
    active.sort_unstable();
    let top = &active[..active.len().min(5)];
    top.choose(&mut rand::rng())
        .map(|(_, id)| *id)
        .or_else(|| configured.filter(|id| fallback.contains(id)))
        .or_else(|| fallback.choose(&mut rand::rng()).copied())
}

async fn clash_channel(
    ctx: &Context,
    guild: GuildId,
    here: ChannelId,
    challenger: u64,
    holder: u64,
    squad_clash: bool,
) -> Option<ChannelId> {
    let (challenger, holder) = tokio::join!(
        guild.member(ctx, UserId::new(challenger)),
        guild.member(ctx, UserId::new(holder)),
    );
    let (challenger, holder) = (challenger.ok()?, holder.ok()?);
    let now = Utc::now().timestamp();
    if [&challenger, &holder].into_iter().any(|member| {
        member
            .communication_disabled_until
            .is_some_and(|until| until.unix_timestamp() > now)
    }) {
        return None;
    }
    let configured = super::channel();
    let allowed = allowed_channels();
    let hidden = msglog::never_logged();
    let bot = ctx.cache.current_user().id;
    let can_play = |guild: &Guild, channel: &GuildChannel| {
        channel_ok(channel, configured, &allowed, &hidden)
            && bot_can(guild, channel, bot, PLAY_PERMISSIONS)
            && guild
                .user_permissions_in(channel, &challenger)
                .contains(PLAY_PERMISSIONS)
            && guild
                .user_permissions_in(channel, &holder)
                .contains(PLAY_PERMISSIONS)
    };
    // A public chat gives squadmates from different houses a place to help.
    let mut private_fallback = None;
    {
        let guild = ctx.cache.guild(guild)?;
        for id in [Some(here.get()), configured].into_iter().flatten() {
            let id = ChannelId::new(id);
            if let Some(channel) = guild
                .channels
                .get(&id)
                .filter(|channel| can_play(&guild, channel))
            {
                if !squad_clash
                    || everyone_permissions(&guild, channel).contains(Permissions::VIEW_CHANNEL)
                {
                    return Some(id);
                }
                private_fallback.get_or_insert(id);
            }
        }
    }
    let activity = recent_activity(now).await;
    let guild = ctx.cache.guild(guild)?;
    let shared = |channel: &GuildChannel| {
        everyone_permissions(&guild, channel).contains(Permissions::VIEW_CHANNEL)
            && can_play(&guild, channel)
    };
    activity
        .into_iter()
        .map(ChannelId::new)
        .find(|id| guild.channels.get(id).is_some_and(shared))
        .or_else(|| {
            guild
                .channels
                .values()
                .filter(|channel| shared(channel))
                .map(|channel| channel.id)
                .min()
        })
        .or(private_fallback)
}

async fn send(ctx: &Context, channel: u64, message: CreateMessage) -> Option<Message> {
    match tokio::time::timeout(
        Duration::from_secs(POST_TIMEOUT as u64),
        ChannelId::new(channel).send_message(&ctx.http, message),
    )
    .await
    {
        Ok(Ok(message)) => Some(message),
        Ok(Err(err)) => {
            tracing::warn!(%err, channel, "doomsday stones: Discord post failed");
            None
        }
        Err(err) => {
            tracing::warn!(%err, channel, "doomsday stones: Discord post timed out");
            None
        }
    }
}

async fn edit(ctx: &Context, channel: u64, post: u64, builder: EditMessage) {
    match tokio::time::timeout(
        Duration::from_secs(POST_TIMEOUT as u64),
        ChannelId::new(channel).edit_message(&ctx.http, MessageId::new(post), builder),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => tracing::warn!(%err, post, "doomsday stones: Discord edit failed"),
        Err(err) => tracing::warn!(%err, post, "doomsday stones: Discord edit timed out"),
    }
}

fn resolve_after(ctx: &Context, seconds: i64) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(seconds as u64)).await;
        let now = Utc::now();
        if matches!(super::phase(now.timestamp()), Phase::Running | Phase::Final)
            && let Some(outcomes) = with_db(|conn| advance(conn, now.timestamp_millis(), false))
        {
            for outcome in outcomes {
                announce_outcome(&ctx, outcome).await;
            }
        }
    });
}

async fn post_round(ctx: &Context, round: &Round) -> Option<Message> {
    let mut builder = CreateMessage::new()
        .allowed_mentions(CreateAllowedMentions::new())
        .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])]);
    let riddle = question(&round.riddle);
    if let (Some(clash), Some(stone)) = (round.clash, round.stone) {
        let how_to_reply = if clash.has_squads() {
            "You or a squadmate can reply for your side."
        } else {
            "Both of you, reply to this post."
        };
        builder = builder
            .allowed_mentions(CreateAllowedMentions::new().users([UserId::new(clash.holder)]))
            .content(format!(
                "⚔️ **Clash for the {}**\n<@{}>, <@{}> is coming for your Stone!\n**{riddle}**\n{how_to_reply} First right answer in 3 min wins. The holder keeps it on a tie or timeout.",
                stone.name(), clash.holder, clash.challenger,
            ));
    } else if let Some(stone) = round.stone {
        builder = builder.content(format!(
            "💎 **{} drop!**\n**{riddle}**\nType your answer here. First right answer in 5 min takes it.",
            stone.name(),
        ));
        let riddle = riddle.to_owned();
        if can_attach(ctx, round.channel)
            && let Ok(Some(png)) =
                tokio::task::spawn_blocking(move || art::stone_drop(stone, &riddle, DROP_SECONDS))
                    .await
        {
            builder = builder.add_file(CreateAttachment::bytes(png, "stone-drop.png"));
        }
    } else {
        builder = builder.content(format!(
            "⚔️ **Clash token drop!**\n**{riddle}**\nFirst right answer here in 5 min wins a challenge against any Stone holder.",
        ));
    }
    let now = Utc::now().timestamp();
    let message = if (round.clash.is_some() || awake(now)) && can_open(now, round.duration()) {
        send(ctx, round.channel, builder).await
    } else {
        None
    };
    if let Some(post) = message {
        let marked = with_db(|conn| {
            mark_posted(
                conn,
                round,
                post.id.get(),
                post.timestamp.timestamp_millis(),
            )
        }) == Some(true);
        if marked {
            resolve_after(ctx, round.duration() + SETTLE_SECONDS);
            return Some(post);
        }
        edit(
            ctx,
            round.channel,
            post.id.get(),
            EditMessage::new()
                .content("This round couldn't start. Try again in a bit.")
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
    }
    with_db(|conn| abandon_unposted(conn, round, Utc::now().timestamp() + POST_RETRY_SECONDS));
    None
}

async fn person(ctx: &Context, user: u64, squad_id: Option<i64>) -> art::Person {
    let squad = squad_id.and_then(|id| {
        with_db(|conn| {
            conn.query_row(
                "SELECT id, name, colour, owner FROM dd_squad WHERE id = ?1",
                [id],
                squad::read,
            )
            .optional()
        })
        .flatten()
        .map(|squad| art::SquadBadge {
            name: squad.name,
            colour: squad.colour,
        })
    });
    entry::profile(ctx, user, squad).await
}

fn clash_button(stone: Stone, id: String) -> CreateButton {
    CreateButton::new(id).label(format!("⚔️ Clash for {}", stone.name()))
}

fn parse_target(id: &str) -> Option<ChallengeTarget> {
    let parts: Vec<_> = id.strip_prefix(PREFIX)?.split(':').collect();
    match parts.as_slice() {
        ["clash", stone, holder] => Some(ChallengeTarget {
            stone: Stone::from_key(stone)?,
            holder: Some(holder.parse::<u64>().ok().filter(|holder| *holder != 0)?),
            token: None,
        }),
        ["token", token, stone] => Some(ChallengeTarget {
            stone: Stone::from_key(stone)?,
            holder: None,
            token: Some(token.parse::<i64>().ok().filter(|token| *token > 0)?),
        }),
        _ => None,
    }
}

async fn announce_outcome(ctx: &Context, outcome: Outcome) {
    let Outcome { round, winner } = outcome;
    let Some(post) = round.post else {
        return;
    };
    let channel = ChannelId::new(round.channel);
    let post = MessageId::new(post);
    let Some(winner) = winner else {
        let answer = round.riddle.split('|').nth(1).unwrap_or_default();
        let name = round.stone.map_or("Clash token", Stone::name);
        let expired = EditMessage::new()
            .content(format!(
                "⌛ **{name} drop closed.**\n{}\nThe answer was **{answer}**.",
                question(&round.riddle),
            ))
            .allowed_mentions(CreateAllowedMentions::new());
        edit(ctx, channel.get(), post.get(), expired).await;
        return;
    };
    let mut builder = CreateMessage::new()
        .reference_message(
            serenity::all::MessageReference::from((channel, post)).fail_if_not_exists(false),
        )
        .allowed_mentions(CreateAllowedMentions::new().replied_user(false));
    if let (Some(clash), Some(stone)) = (round.clash, round.stone) {
        let mut content = if winner == clash.challenger {
            format!(
                "⚔️ <@{winner}> steals the **{}**! **+40** Doomsday points.",
                stone.name()
            )
        } else {
            format!("🛡️ <@{winner}> keeps the **{}**!", stone.name())
        };
        if let Some(answer) = round
            .first_correct
            .filter(|answer| answer.answerer != winner)
        {
            content.push_str(&format!(" Squad assist by <@{}>.", answer.answerer));
        }
        builder = builder
            .content(content)
            .components(vec![clash_row(stone, winner)]);
        if can_attach(ctx, round.channel) {
            let (challenger, holder) = tokio::join!(
                person(ctx, clash.challenger, clash.challenger_squad_id),
                person(ctx, clash.holder, clash.holder_squad_id),
            );
            if let Ok(Some(png)) =
                tokio::task::spawn_blocking(move || art::stone_clash(stone, &challenger, &holder))
                    .await
            {
                builder = builder.add_file(CreateAttachment::bytes(png, "stone-clash.png"));
            }
        }
    } else if let Some(stone) = round.stone {
        builder = builder
            .content(format!(
                "💎 <@{winner}> claims the **{}**! **+25** Doomsday points.",
                stone.name()
            ))
            .components(vec![clash_row(stone, winner)]);
        if can_attach(ctx, round.channel) {
            let winner = person(
                ctx,
                winner,
                round.first_correct.and_then(|answer| answer.squad_id),
            )
            .await;
            if let Ok(Some(png)) =
                tokio::task::spawn_blocking(move || art::stone_claimed(stone, &winner)).await
            {
                builder = builder.add_file(CreateAttachment::bytes(png, "stone-claimed.png"));
            }
        }
    } else {
        let mut rows: Vec<_> = Stone::ALL
            .chunks(5)
            .map(|stones| {
                CreateActionRow::Buttons(
                    stones
                        .iter()
                        .map(|stone| {
                            clash_button(
                                *stone,
                                format!("{PREFIX}token:{}:{}", round.id, stone.key()),
                            )
                        })
                        .collect(),
                )
            })
            .collect();
        if let Some(CreateActionRow::Buttons(last)) = rows.last_mut() {
            last.push(entry::event_button());
        }
        builder = builder
            .content(format!(
                "⚔️ <@{winner}> wins a **Clash token**! Pick a Stone to challenge its holder once."
            ))
            .components(rows);
    }
    send(ctx, round.channel, builder).await;
}

fn clash_row(stone: Stone, holder: u64) -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        clash_button(stone, format!("{PREFIX}clash:{}:{holder}", stone.key())),
        entry::event_button(),
    ])
}

/// Every message in an allowed channel (bots and DMs already dropped).
pub async fn on_message(ctx: &Context, msg: &Message) {
    if msg.author.bot
        || msg.guild_id.is_none()
        || msg.content.trim().is_empty()
        || msg.content.len() > 160
    {
        return;
    }
    let now = Utc::now();
    if super::phase(now.timestamp()) != Phase::Running {
        return;
    }
    let answer = Answer {
        channel: msg.channel_id.get(),
        message: msg.id.get(),
        reply: msg
            .message_reference
            .as_ref()
            .and_then(|reference| reference.message_id)
            .map(MessageId::get),
        user: msg.author.id.get(),
        text: &msg.content,
        sent_at_ms: msg.timestamp.timestamp_millis(),
        now_ms: now.timestamp_millis(),
    };
    if with_db(|conn| receive_answer(conn, answer)) == Some(true) {
        resolve_after(ctx, SETTLE_SECONDS);
    }
}

async fn start_from_button(
    ctx: &Context,
    c: &ComponentInteraction,
    mut target: ChallengeTarget,
) -> String {
    let now = Utc::now().timestamp();
    if !can_open(now, CLASH_SECONDS) {
        return "Stone Clashes are closed.".into();
    }
    let Some(guild) = c.guild_id else {
        return "Stone Clashes are played in the server.".into();
    };
    let user = c.user.id.get();
    let Some((status, squad_clash)) = with_db(|conn| {
        let status = challenge_status(conn, user, target, now)?;
        let squad_clash = if let Challenge::Holder(holder) = status {
            squad::id_of(conn, user)?.is_some() || squad::id_of(conn, holder)?.is_some()
        } else {
            false
        };
        Ok((status, squad_clash))
    }) else {
        return "Couldn't start a Clash. Try again in a bit.".into();
    };
    let Challenge::Holder(holder) = status else {
        return status.message().into();
    };
    let Some(channel) = clash_channel(ctx, guild, c.channel_id, user, holder, squad_clash).await
    else {
        return "Couldn't find a chat where both of you can answer.".into();
    };
    target.holder = Some(holder);
    let now = Utc::now().timestamp();
    if !can_open(now, CLASH_SECONDS) {
        return "Stone Clashes are closed.".into();
    }
    match with_db(|conn| reserve_clash(conn, channel.get(), user, target, now)) {
        Some(Ok(round)) => {
            if let Some(post) = post_round(ctx, &round).await {
                format!("Clash posted! {}", post.link())
            } else {
                "Couldn't post the Clash. Try again in a bit.".into()
            }
        }
        Some(Err(status)) => status.message().into(),
        None => "Couldn't start a Clash. Try again in a bit.".into(),
    }
}

/// Buttons whose custom_id starts with `dd:stone:`. Returns true if handled.
pub async fn on_component(ctx: &Context, c: &ComponentInteraction) -> bool {
    if !c.data.custom_id.starts_with(PREFIX) {
        return false;
    }
    if c.defer_ephemeral(&ctx.http).await.is_ok() {
        let text = match parse_target(&c.data.custom_id) {
            Some(target) => start_from_button(ctx, c, target).await,
            None => "This Clash button has expired.".into(),
        };
        let response = EditInteractionResponse::new()
            .content(text)
            .allowed_mentions(CreateAllowedMentions::new());
        if let Err(err) = c.edit_response(&ctx.http, response).await {
            tracing::warn!(%err, "doomsday stones: could not confirm Clash interaction");
        }
    }
    true
}

/// Called about every 30 s to schedule drops, resolve rounds and pay holdings.
pub async fn tick(ctx: &Context, now: i64) {
    let phase = super::phase(now);
    if !matches!(phase, Phase::Running | Phase::Final) {
        return;
    }
    if let Some(outcomes) = with_db(|conn| advance(conn, now * 1000, true)) {
        for outcome in outcomes {
            announce_outcome(ctx, outcome).await;
        }
    }
    if !can_open(now, DROP_SECONDS) || with_db(|conn| drop_due(conn, now)) != Some(true) {
        return;
    }
    let Some(channel) = drop_channel(ctx, now).await else {
        return;
    };
    let now = Utc::now().timestamp();
    if awake(now)
        && can_open(now, DROP_SECONDS)
        && let Some(round) = with_db(|conn| reserve_drop(conn, channel, now)).flatten()
    {
        post_round(ctx, &round).await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const HERE: u64 = 50;
    const POST: u64 = 100;
    const HOLDER: u64 = 1;
    const CHALLENGER: u64 = 2;
    const ANSWER: &str = "Which hammer?|Mjolnir|Thor's hammer";

    fn day_start() -> i64 {
        points::ist_day_start("2026-12-13").unwrap()
    }

    fn hold(conn: &Connection, stone: Stone, user: u64) {
        conn.execute(
            "INSERT INTO dd_stone_holding (stone, holder) VALUES (?1, ?2)
             ON CONFLICT (stone) DO UPDATE SET holder = excluded.holder",
            params![stone.key(), user as i64],
        )
        .unwrap();
    }

    fn post(conn: &Connection, round: &Round, starts: i64) {
        conn.execute(
            "UPDATE dd_stone_round SET riddle = ?1 WHERE id = ?2",
            params![ANSWER, round.id],
        )
        .unwrap();
        assert!(mark_posted(conn, round, POST, starts * 1000).unwrap());
    }

    fn guess(user: u64, sent_at_ms: i64) -> Answer<'static> {
        Answer {
            channel: HERE,
            message: POST + 1,
            reply: None,
            user,
            text: "Mjolnir",
            sent_at_ms,
            now_ms: sent_at_ms + 50,
        }
    }

    fn target(stone: Stone) -> ChallengeTarget {
        ChallengeTarget {
            stone,
            holder: Some(HOLDER),
            token: None,
        }
    }

    #[test]
    fn bank_is_well_formed_and_answers_accept_typos_and_aliases() {
        let mut questions = HashSet::new();
        assert!(BANK.len() >= 150);
        for line in BANK.iter() {
            let mut fields = line.split('|');
            let prompt = fields.next().unwrap();
            assert!(questions.insert(prompt), "duplicate question {prompt}");
            let answers: Vec<_> = fields.collect();
            assert!(!answers.is_empty(), "no answer for {prompt}");
            assert!(answers.iter().all(|answer| !answer.is_empty()
                && answer.trim() == *answer
                && correct(line, answer)));
            assert!(prompt.len() < 130 && !prompt.contains('—'));
        }
        for alias in ["mjölnir", " Mjolnr! ", "Thor’s-hammer", "the mjolnir"] {
            assert!(correct(ANSWER, alias), "{alias} should count");
        }
        assert!(!correct(ANSWER, "Stormbreaker"));
        assert!(!correct(ANSWER, "Is it Mjolnir or Stormbreaker?"));
        assert!(!correct("Which trickster?|Loki", "Lok"));
        assert!(!correct(
            "Which sequel?|Iron Man 3|Iron Man Three",
            "Iron Man 2"
        ));
    }

    #[test]
    fn drop_schedule_can_cross_midnight_but_skips_the_quiet_window() {
        let midnight = day_start();
        assert!(awake(midnight));
        assert!(!awake(midnight + 3600));
        assert!(!awake(midnight + 10 * 3600 - 1));
        assert!(awake(midnight + 10 * 3600));
        let morning = midnight + 10 * 3600;
        let previous_late_night = midnight - 3600;
        assert_eq!(
            next_drop(previous_late_night, 90 * 60, 7 * 60),
            midnight + 30 * 60
        );
        assert_eq!(
            next_drop(previous_late_night, 2 * 3600, 7 * 60),
            morning + 7 * 60
        );
        assert_eq!(next_drop(morning, 3 * 3600, 7 * 60), morning + 3 * 3600);
    }

    #[test]
    fn drop_awards_only_the_first_correct_chat_answer_before_expiry() {
        let mut conn = super::super::memory();
        let start = day_start() + 12 * 3600;
        for stone in Stone::ALL.into_iter().filter(|stone| *stone != Stone::Mind) {
            hold(&conn, stone, HOLDER);
        }
        set_next(&conn, start).unwrap();
        let round = reserve_drop(&mut conn, HERE, start).unwrap().unwrap();
        assert_eq!(round.stone, Some(Stone::Mind));
        assert!(reserve_drop(&mut conn, HERE, start).unwrap().is_none());

        let sent_at = (start + 3) * 1000;
        assert!(
            !receive_answer(&mut conn, guess(CHALLENGER, sent_at)).unwrap(),
            "not yet published"
        );
        post(&conn, &round, start);
        assert!(
            !receive_answer(
                &mut conn,
                Answer {
                    channel: 51,
                    ..guess(CHALLENGER, sent_at)
                }
            )
            .unwrap()
        );
        assert!(
            !receive_answer(
                &mut conn,
                Answer {
                    message: POST,
                    ..guess(CHALLENGER, sent_at)
                }
            )
            .unwrap()
        );
        assert!(
            !receive_answer(&mut conn, guess(CHALLENGER, (start + DROP_SECONDS) * 1000)).unwrap()
        );
        assert!(receive_answer(&mut conn, guess(HOLDER, sent_at + 1)).unwrap());
        assert!(
            receive_answer(
                &mut conn,
                Answer {
                    now_ms: sent_at + 100,
                    ..guess(CHALLENGER, sent_at)
                }
            )
            .unwrap()
        );
        assert!(
            advance(&mut conn, sent_at + SETTLE_MS - 1, false)
                .unwrap()
                .is_empty()
        );
        let outcomes = advance(&mut conn, sent_at + SETTLE_MS, false).unwrap();
        assert_eq!(outcomes[0].winner, Some(CHALLENGER));
        assert_eq!(
            current_holder(&conn, Stone::Mind).unwrap(),
            Some(CHALLENGER)
        );
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 25);
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 0);
        assert!(squad::id_of(&conn, CHALLENGER).unwrap().is_none());
        assert!(
            advance(&mut conn, sent_at + SETTLE_MS + 1, false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn clash_earliest_correct_reply_steals_and_equal_timestamps_favor_the_holder() {
        for (holder_delay, winner, steal_points) in [(0, HOLDER, 0), (1, CHALLENGER, 40)] {
            let mut conn = super::super::memory();
            hold(&conn, Stone::Mind, HOLDER);
            let start = day_start();
            let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Mind), start)
                .unwrap()
                .unwrap();
            post(&conn, &round, start);
            let sent_at = (start + 3) * 1000;
            assert!(
                !receive_answer(&mut conn, guess(CHALLENGER, sent_at)).unwrap(),
                "Clash answers must be replies"
            );
            assert!(
                !receive_answer(
                    &mut conn,
                    Answer {
                        reply: Some(POST),
                        ..guess(3, sent_at)
                    }
                )
                .unwrap(),
                "only the two players"
            );
            assert!(
                receive_answer(
                    &mut conn,
                    Answer {
                        reply: Some(POST),
                        ..guess(CHALLENGER, sent_at)
                    }
                )
                .unwrap()
            );
            assert_eq!(
                receive_answer(
                    &mut conn,
                    Answer {
                        reply: Some(POST),
                        ..guess(HOLDER, sent_at + holder_delay)
                    }
                )
                .unwrap(),
                holder_delay == 0
            );
            let outcomes = advance(&mut conn, sent_at + SETTLE_MS, false).unwrap();
            assert_eq!(outcomes[0].winner, Some(winner));
            assert_eq!(current_holder(&conn, Stone::Mind).unwrap(), Some(winner));
            assert_eq!(
                score::member_total(&conn, CHALLENGER).unwrap(),
                steal_points
            );
            assert!(
                advance(&mut conn, sent_at + SETTLE_MS + 1, false)
                    .unwrap()
                    .is_empty()
            );
            if winner == CHALLENGER {
                assert_eq!(
                    challenge_status(&conn, 3, target(Stone::Mind), start + 6).unwrap(),
                    Challenge::Gone
                );
                let changed = ChallengeTarget {
                    holder: Some(CHALLENGER),
                    ..target(Stone::Mind)
                };
                assert_eq!(
                    challenge_status(&conn, 3, changed, start + 6).unwrap(),
                    Challenge::Holder(CHALLENGER)
                );
            }
        }
    }

    #[test]
    fn squadmates_can_answer_for_either_side_and_holder_rep_wins_ties() {
        const CHALLENGER_REP: u64 = 10;
        const HOLDER_REP: u64 = 11;
        for holder_delay in [0, 1] {
            let mut conn = super::super::memory();
            let start = day_start();
            hold(&conn, Stone::Mind, HOLDER);
            let attacking = squad::create(&mut conn, CHALLENGER, "Chai Crew", start).unwrap();
            squad::create(&mut conn, HOLDER, "Midnight Crew", start).unwrap();
            for (user, rep) in [(CHALLENGER, CHALLENGER_REP), (HOLDER, HOLDER_REP)] {
                let invite = squad::invite(&mut conn, user, rep, 5, start).unwrap();
                squad::respond(&mut conn, rep, invite, true, 5, start).unwrap();
            }
            assert_eq!(
                challenge_status(&conn, HOLDER_REP, target(Stone::Mind), start).unwrap(),
                Challenge::SquadStone
            );

            let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Mind), start)
                .unwrap()
                .unwrap();
            post(&conn, &round, start);
            let sent_at = (start + 3) * 1000;
            let reply = |user, at| Answer {
                reply: Some(POST),
                ..guess(user, at)
            };
            assert!(receive_answer(&mut conn, reply(CHALLENGER_REP, sent_at)).unwrap());
            assert_eq!(
                receive_answer(&mut conn, reply(HOLDER_REP, sent_at + holder_delay)).unwrap(),
                holder_delay == 0
            );

            // Score attribution is written when the answer arrives, before settling.
            squad::leave(&mut conn, CHALLENGER, attacking.id, start + 4).unwrap();
            let winning_side = if holder_delay == 0 {
                HOLDER
            } else {
                CHALLENGER
            };
            let outcomes = advance(&mut conn, sent_at + SETTLE_MS, false).unwrap();
            assert_eq!(outcomes[0].winner, Some(winning_side));
            assert_eq!(
                current_holder(&conn, Stone::Mind).unwrap(),
                Some(winning_side)
            );
            assert_eq!(score::member_total(&conn, CHALLENGER_REP).unwrap(), 0);
            let score = if holder_delay == 0 { 0 } else { 40 };
            assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), score);
            let totals = score::squad_totals(&conn).unwrap();
            assert_eq!(
                totals
                    .iter()
                    .find(|(squad, _)| squad.id == attacking.id)
                    .unwrap()
                    .1,
                score
            );
        }
    }

    #[test]
    fn a_former_squadmate_cannot_answer_on_behalf_of_a_clash_side() {
        const REP: u64 = 10;
        let mut conn = super::super::memory();
        let start = day_start();
        hold(&conn, Stone::Mind, HOLDER);
        let attacking = squad::create(&mut conn, CHALLENGER, "Chai Crew", start).unwrap();
        let invite = squad::invite(&mut conn, CHALLENGER, REP, 5, start).unwrap();
        squad::respond(&mut conn, REP, invite, true, 5, start).unwrap();
        let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Mind), start)
            .unwrap()
            .unwrap();
        post(&conn, &round, start);
        squad::leave(&mut conn, REP, attacking.id, start + 1).unwrap();

        let sent_at = (start + 3) * 1000;
        let reply = |user| Answer {
            reply: Some(POST),
            ..guess(user, sent_at)
        };
        assert!(!receive_answer(&mut conn, reply(REP)).unwrap());
        assert!(receive_answer(&mut conn, reply(CHALLENGER)).unwrap());
    }

    #[test]
    fn timeout_and_cooldown_are_scoped_to_the_holder_and_stone() {
        let mut conn = super::super::memory();
        let start = day_start();
        hold(&conn, Stone::Space, HOLDER);
        hold(&conn, Stone::Mind, HOLDER);
        let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Space), start)
            .unwrap()
            .unwrap();
        post(&conn, &round, start);
        assert_eq!(
            challenge_status(&conn, 3, target(Stone::Space), start + 1).unwrap(),
            Challenge::Busy
        );
        let expires = (start + CLASH_SECONDS) * 1000;
        assert!(
            !receive_answer(
                &mut conn,
                Answer {
                    reply: Some(POST),
                    ..guess(CHALLENGER, expires)
                }
            )
            .unwrap()
        );
        let outcome = advance(&mut conn, expires + SETTLE_MS, false).unwrap();
        assert_eq!(outcome[0].winner, Some(HOLDER));
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 0);
        assert_eq!(
            challenge_status(&conn, 3, target(Stone::Space), start + CLASH_COOLDOWN - 1).unwrap(),
            Challenge::Cooldown
        );
        assert_eq!(
            challenge_status(&conn, 3, target(Stone::Mind), start + CLASH_SECONDS).unwrap(),
            Challenge::Holder(HOLDER)
        );
        assert_eq!(
            challenge_status(&conn, 3, target(Stone::Space), start + CLASH_COOLDOWN).unwrap(),
            Challenge::Holder(HOLDER)
        );
    }

    #[test]
    fn challenger_gets_three_starts_per_ist_day() {
        let mut conn = super::super::memory();
        let start = day_start() + 12 * 3600;
        for stone in Stone::ALL.into_iter().take(4) {
            hold(&conn, stone, HOLDER);
        }
        for (index, stone) in Stone::ALL.into_iter().take(3).enumerate() {
            let starts = start + index as i64 * CLASH_SECONDS * 2;
            let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(stone), starts)
                .unwrap()
                .unwrap();
            post(&conn, &round, starts);
            advance(
                &mut conn,
                (starts + CLASH_SECONDS) * 1000 + SETTLE_MS,
                false,
            )
            .unwrap();
        }
        assert_eq!(
            challenge_status(&conn, CHALLENGER, target(Stone::Power), start + 3600).unwrap(),
            Challenge::DailyLimit
        );
        assert_eq!(
            challenge_status(&conn, 3, target(Stone::Power), start + 3600).unwrap(),
            Challenge::Holder(HOLDER)
        );
        assert_eq!(
            challenge_status(
                &conn,
                CHALLENGER,
                target(Stone::Power),
                day_start() + 24 * 3600
            )
            .unwrap(),
            Challenge::Holder(HOLDER)
        );
    }

    #[test]
    fn token_is_bound_to_its_winner_spent_once_and_refunded_if_unposted() {
        let mut conn = super::super::memory();
        let start = day_start() + 12 * 3600;
        for stone in Stone::ALL {
            hold(&conn, stone, HOLDER);
        }
        assert_eq!(
            challenge_status(&conn, CHALLENGER, target(Stone::Space), start).unwrap(),
            Challenge::NeedToken
        );
        set_next(&conn, start).unwrap();
        let drop = reserve_drop(&mut conn, HERE, start).unwrap().unwrap();
        assert!(drop.stone.is_none());
        post(&conn, &drop, start);
        assert!(receive_answer(&mut conn, guess(CHALLENGER, (start + 1) * 1000)).unwrap());
        let outcomes = advance(&mut conn, (start + 1) * 1000 + SETTLE_MS, false).unwrap();
        assert_eq!(outcomes[0].winner, Some(CHALLENGER));
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 0);
        assert!(
            holders(&conn)
                .unwrap()
                .into_iter()
                .all(|(_, holder)| holder == Some(HOLDER))
        );

        let space = ChallengeTarget {
            token: Some(drop.id),
            ..target(Stone::Space)
        };
        let mind = ChallengeTarget {
            stone: Stone::Mind,
            ..space
        };
        assert_eq!(
            challenge_status(&conn, 3, space, start + 5).unwrap(),
            Challenge::NeedToken
        );
        let pending = reserve_clash(&mut conn, HERE, CHALLENGER, space, start + 5)
            .unwrap()
            .unwrap();
        assert_eq!(
            challenge_status(&conn, CHALLENGER, mind, start + 5).unwrap(),
            Challenge::NeedToken
        );
        abandon_unposted(&mut conn, &pending, start + 10).unwrap();
        assert_eq!(
            challenge_status(&conn, CHALLENGER, space, start + 10).unwrap(),
            Challenge::Holder(HOLDER)
        );
        let posted = reserve_clash(&mut conn, HERE, CHALLENGER, mind, start + 10)
            .unwrap()
            .unwrap();
        post(&conn, &posted, start + 10);
        advance(
            &mut conn,
            (start + 10 + CLASH_SECONDS) * 1000 + SETTLE_MS,
            false,
        )
        .unwrap();
        assert_eq!(
            challenge_status(&conn, CHALLENGER, space, start + 3600).unwrap(),
            Challenge::NeedToken
        );
        assert_eq!(unused_token(&conn, CHALLENGER, None).unwrap(), None);
    }

    #[test]
    fn holding_pays_each_member_once_per_stone_per_ist_day() {
        let mut conn = super::super::memory();
        let start = day_start();
        hold(&conn, Stone::Space, HOLDER);
        hold(&conn, Stone::Mind, HOLDER);
        advance(&mut conn, start * 1000, true).unwrap();
        advance(&mut conn, (start + 1) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 20);

        hold(&conn, Stone::Space, CHALLENGER);
        advance(&mut conn, (start + 86399) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 10);
        hold(&conn, Stone::Space, HOLDER);
        advance(&mut conn, (start + 86399) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 20);
        hold(&conn, Stone::Space, CHALLENGER);
        advance(&mut conn, (start + 86400) * 1000, true).unwrap();
        advance(&mut conn, (start + 86401) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 30);
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 20);
    }
}
