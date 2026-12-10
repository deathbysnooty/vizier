//! Doomsday's Stone drops, chat trivia, Clashes and daily holding points.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::Utc;
use rand::seq::{IndexedRandom, IteratorRandom, SliceRandom};
use rand::{Rng, RngExt};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serenity::all::{
    ActionRowComponent, ButtonStyle, ChannelId, ChannelType, ComponentInteraction, Context,
    CreateActionRow, CreateAllowedMentions, CreateAttachment, CreateButton, CreateInputText,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage, CreateModal,
    EditInteractionResponse, EditMessage, Guild, GuildChannel, GuildId, InputTextStyle, Message,
    MessageId, ModalInteraction, Nonce, PermissionOverwriteType, Permissions, UserId,
};

use super::super::{allowed_channels, control, frog_answer, house, msglog, points, stats, weekly};
use super::{Joker, Phase, Stone, art, cards, entry, raid, score, squad, squads_enabled};

const PREFIX: &str = "dd:stone:";
/// The "Answer" button on drops and Clashes, and the box it opens (owner,
/// 11 Dec: answer in a box instead of replying to the post).
const ANSWER: &str = "dd:stone:answer";
pub const ANSWER_FORM: &str = "dd:stone:answerform";

fn answer_button() -> CreateButton {
    CreateButton::new(ANSWER).label("Answer").emoji('✍').style(ButtonStyle::Success)
}
const DROP_SECONDS: i64 = 5 * 60;
const CLASH_SECONDS: i64 = 3 * 60;
const SETTLE_SECONDS: i64 = 2;
const SETTLE_MS: i64 = SETTLE_SECONDS * 1000;
const CLASH_COOLDOWN: i64 = 60 * 60;
const CLASH_DAILY_LIMIT: i64 = 3;
const JIO_DELAY_MS: i64 = 5000;
const SCATTER_FIRST_DELAY: i64 = 3600;
const SCATTER_SPACING: i64 = 2 * 3600 + 30 * 60;
static RESTART_POSTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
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
    CREATE TABLE IF NOT EXISTS dd_stone_scatter (
        stone TEXT PRIMARY KEY,
        due_at INTEGER NOT NULL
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
        challenger_jio INTEGER,
        holder_jio INTEGER,
        restart_of INTEGER,
        restart_card INTEGER,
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
        "challenger_jio",
        "holder_jio",
        "restart_of",
        "restart_card",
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
    tx.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS dd_stone_one_restart ON dd_stone_round (restart_of)
         WHERE restart_of IS NOT NULL",
        [],
    )?;
    tx.commit()
}

#[derive(Clone, Copy, Debug)]
struct Clash {
    challenger: u64,
    holder: u64,
    challenger_squad_id: Option<i64>,
    holder_squad_id: Option<i64>,
    challenger_jio: Option<i64>,
    holder_jio: Option<i64>,
}

impl Clash {
    fn player_for(self, conn: &Connection, user: u64, squads: bool) -> rusqlite::Result<Option<u64>> {
        if user == self.challenger || user == self.holder {
            return Ok(Some(user));
        }
        let Some(squad_id) = squad::playing_id(conn, user, squads)? else {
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

    fn delayed(self, player: u64) -> bool {
        let opposing_card = if player == self.challenger {
            self.holder_jio
        } else {
            self.challenger_jio
        };
        opposing_card.is_some()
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
    started_at: i64,
    restart_of: Option<i64>,
    restart_card: Option<i64>,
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
            started_at: row.get("started_at")?,
            restart_of: row.get("restart_of")?,
            restart_card: row.get("restart_card")?,
            clash: challenger
                .map(|challenger| {
                    Ok::<_, rusqlite::Error>(Clash {
                        challenger: challenger as u64,
                        holder: row.get::<_, i64>("holder")? as u64,
                        challenger_squad_id: row.get("challenger_squad_id")?,
                        holder_squad_id: row.get("holder_squad_id")?,
                        challenger_jio: row.get("challenger_jio")?,
                        holder_jio: row.get("holder_jio")?,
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
    earned: i64,
    snapped: bool,
    scattered: bool,
}

static BANK: LazyLock<BTreeMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| {
    let mut categories = BTreeMap::<_, Vec<_>>::new();
    let mut category = "marvel";
    for line in include_str!("stones_bank.txt").lines().map(str::trim) {
        if let Some(tag) = line.strip_prefix("# category:") {
            category = tag.trim();
        } else if !line.is_empty() && !line.starts_with('#') {
            categories.entry(category).or_default().push(line);
        }
    }
    categories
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

#[derive(Default)]
struct RiddleUse {
    draws: usize,
    active: bool,
}

fn pick_riddle(
    history: &HashMap<String, RiddleUse>,
    stone: Option<Stone>,
    rng: &mut impl Rng,
) -> Option<&'static str> {
    let mut choices = BTreeMap::<_, Vec<_>>::new();
    let mut best = (usize::MAX, true);
    for (&category, riddles) in BANK.iter() {
        for &riddle in riddles {
            let usage = history.get(question(riddle));
            let draws = usage.map_or(0, |usage| usage.draws);
            if draws > best.0 || usage.is_some_and(|usage| usage.active) {
                continue;
            }
            // Use unseen questions first. Within a rotation, prefer answers the
            // Stone's name does not give away.
            let matches_stone = stone
                .is_some_and(|stone| correct(riddle, stone.name()) || correct(riddle, stone.key()));
            let rank = (draws, matches_stone);
            if rank < best {
                choices.clear();
                best = rank;
            }
            if rank == best {
                choices.entry(category).or_default().push(riddle);
            }
        }
    }

    // Give Marvel 30% while both sides have questions. Give the remaining
    // categories equal odds, independent of how many questions each has left.
    if let Some(marvel) = choices.remove("marvel")
        && (choices.is_empty() || rng.random_bool(0.30))
    {
        return marvel.choose(rng).copied();
    }
    choices.values().choose(rng)?.choose(rng).copied()
}

fn next_riddle(conn: &Connection, stone: Option<Stone>) -> rusqlite::Result<&'static str> {
    // Posted questions and pending reservations share one history. A round
    // abandoned before posting does not spend a question.
    let mut stmt = conn.prepare(
        "SELECT riddle, closed_at IS NULL FROM dd_stone_round
         WHERE riddle <> '' AND (message_id IS NOT NULL OR closed_at IS NULL)",
    )?;
    let mut rows = stmt.query([])?;
    let mut history = HashMap::<_, RiddleUse>::new();
    while let Some(row) = rows.next()? {
        let riddle: String = row.get(0)?;
        let usage = history.entry(question(&riddle).to_owned()).or_default();
        usage.draws += 1;
        usage.active |= row.get::<_, bool>(1)?;
    }
    pick_riddle(&history, stone, &mut rand::rng()).ok_or(rusqlite::Error::InvalidQuery)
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

pub(super) fn awake(now: i64) -> bool {
    matches!(points::ist_hour(now), 0 | 10..=23)
}

fn can_open(now: i64, duration: i64) -> bool {
    super::phase(now) == Phase::Running
        && now + duration + SETTLE_SECONDS + POST_TIMEOUT < super::final_at()
}

pub(super) fn next_drop(now: i64, delay: i64, morning_jitter: i64) -> i64 {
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
    let scatter = next_scattered(conn)?;
    Ok(!active && awake(now) && now >= next && scatter.is_none_or(|(_, due)| now >= due))
}

fn next_scattered(conn: &Connection) -> rusqlite::Result<Option<(Stone, i64)>> {
    conn.query_row(
        "SELECT stone,due_at FROM dd_stone_scatter ORDER BY due_at LIMIT 1",
        [],
        |row| {
            let key = row.get::<_, String>(0)?;
            Ok((
                Stone::from_key(&key).ok_or(rusqlite::Error::InvalidQuery)?,
                row.get(1)?,
            ))
        },
    )
    .optional()
}

/// Travel through open drop hours, keeping spaced drops even when dawn interrupts the scatter.
fn scatter_after(mut now: i64, mut seconds: i64) -> i64 {
    loop {
        if !awake(now) {
            now = next_drop(now, 0, 0);
        }
        let day = points::ist_day_start(&points::ist_day(now)).unwrap_or(now);
        let until_close = if points::ist_hour(now) == 0 {
            day + 3600
        } else {
            day + 25 * 3600
        };
        let open_for = until_close - now;
        if seconds < open_for {
            return now + seconds;
        }
        seconds -= open_for;
        now = until_close;
    }
}

fn scatter(conn: &Connection, now: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM dd_stone_holding", [])?;
    let mut order = Stone::ALL;
    order.shuffle(&mut rand::rng());
    for (index, stone) in order.into_iter().enumerate() {
        conn.execute(
            "INSERT INTO dd_stone_scatter (stone,due_at) VALUES (?1,?2)
             ON CONFLICT (stone) DO UPDATE SET due_at=excluded.due_at",
            params![
                stone.key(),
                scatter_after(now, SCATTER_FIRST_DELAY + index as i64 * SCATTER_SPACING)
            ],
        )?;
    }
    set_next(conn, now)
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
    let scatter = next_scattered(&tx)?;
    let stone = scatter
        .map(|(stone, _)| stone)
        .or_else(|| wild.choose(&mut rand::rng()).copied());
    tx.execute(
        "INSERT INTO dd_stone_round (channel_id, stone, riddle, started_at) VALUES (?1, ?2, ?3, ?4)",
        params![channel as i64, stone.map(Stone::key), next_riddle(&tx, stone)?, now],
    )?;
    let round = find_round(&tx, tx.last_insert_rowid())?;
    if scatter.is_none() {
        set_next(&tx, schedule_drop(now))?;
    }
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
            50,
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
    ChaiBreak,
    MummyKaPhone,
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
            Self::ChaiBreak => {
                "☕ This holder is on Chai Break. Try again when their shield wears off."
            }
            Self::MummyKaPhone => "📱 Mummy Ka Phone! The holder cancelled this Clash.",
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
    squads: bool,
) -> rusqlite::Result<Challenge> {
    let Some(holder) = current_holder(conn, target.stone)?
        .filter(|h| target.holder.is_none_or(|expected| *h == expected))
    else {
        return Ok(Challenge::Gone);
    };
    if holder == user {
        return Ok(Challenge::OwnStone);
    }
    if let Some(squad_id) = squad::playing_id(conn, user, squads)?
        && squad::id_of(conn, holder)? == Some(squad_id)
    {
        return Ok(Challenge::SquadStone);
    }
    if cards::chai_until(conn, holder, now)?.is_some() {
        return Ok(Challenge::ChaiBreak);
    }
    let (busy, cooldown): (bool, bool) = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dd_stone_round WHERE stone = ?1 AND challenger IS NOT NULL AND closed_at IS NULL),
                EXISTS (SELECT 1 FROM dd_stone_round WHERE stone = ?1 AND holder = ?2 AND started_at > ?3 AND restart_of IS NULL)",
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
        "SELECT COUNT(*) FROM dd_stone_round WHERE challenger = ?1 AND started_at >= ?2 AND restart_of IS NULL",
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
    squads: bool,
) -> rusqlite::Result<Result<Round, Challenge>> {
    let tx = conn.transaction()?;
    let status = challenge_status(&tx, user, target, now, squads)?;
    let Challenge::Holder(holder) = status else {
        return Ok(Err(status));
    };
    let all_held = holders(&tx)?.iter().all(|(_, holder)| holder.is_some());
    let token = if all_held || target.token.is_some() {
        unused_token(&tx, user, target.token)?
    } else {
        None
    };
    if cards::spend(&tx, holder, Joker::MummyKaPhone, now)?.is_some() {
        tx.execute(
            "INSERT INTO dd_stone_round (channel_id,stone,riddle,started_at,challenger,holder,closed_at)
             VALUES (?1,?2,'',?3,?4,?5,?3)",
            params![channel as i64, target.stone.key(), now, user as i64, holder as i64],
        )?;
        tx.commit()?;
        return Ok(Err(Challenge::MummyKaPhone));
    }
    let challenger_jio = cards::spend(&tx, user, Joker::JioNetworkDown, now)?;
    let holder_jio = cards::spend(&tx, holder, Joker::JioNetworkDown, now)?;
    tx.execute(
        "INSERT INTO dd_stone_round (
            channel_id, stone, riddle, started_at, challenger, holder, token_id, challenger_squad_id,
            holder_squad_id, challenger_jio, holder_jio
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            channel as i64, target.stone.key(), next_riddle(&tx, Some(target.stone))?, now, user as i64, holder as i64,
            token, squad::playing_id(&tx, user, squads)?, squad::playing_id(&tx, holder, squads)?, challenger_jio, holder_jio,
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
    let tx = conn.unchecked_transaction()?;
    let rows = tx.execute(
        "UPDATE dd_stone_round SET message_id = ?1, opened_at_ms = ?2, deadline_ms = ?3
         WHERE id = ?4 AND message_id IS NULL AND closed_at IS NULL",
        params![
            message as i64,
            opened_at_ms,
            opened_at_ms + round.duration() * 1000,
            round.id
        ],
    )?;
    if rows == 1
        && round.clash.is_none()
        && let Some(stone) = round.stone
    {
        let scattered = tx.execute("DELETE FROM dd_stone_scatter WHERE stone=?1", [stone.key()])?;
        if scattered == 1 && next_scattered(&tx)?.is_none() {
            set_next(&tx, schedule_drop(opened_at_ms / 1000))?;
        }
    }
    tx.commit()?;
    Ok(rows == 1)
}

fn refund_jio(conn: &Connection, round: &Round) -> rusqlite::Result<()> {
    if let Some(clash) = round.clash {
        cards::refund(conn, clash.challenger_jio)?;
        cards::refund(conn, clash.holder_jio)?;
    }
    Ok(())
}

fn abandon_unposted(conn: &mut Connection, round: &Round, retry_at: i64) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let removed = tx.execute(
        "DELETE FROM dd_stone_round WHERE id = ?1 AND message_id IS NULL AND closed_at IS NULL",
        [round.id],
    )?;
    if removed != 0 {
        refund_jio(&tx, round)?;
        if round.clash.is_none() {
            set_next(&tx, retry_at)?;
        }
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

fn receive_answer(conn: &mut Connection, answer: Answer<'_>, squads: bool) -> rusqlite::Result<bool> {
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
            let Some(player) = clash.player_for(&tx, answer.user, squads)? else {
                continue;
            };
            if clash.delayed(player) && answer.sent_at_ms < opened_at_ms + JIO_DELAY_MS {
                continue;
            }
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
            params![answer.user as i64, player as i64, answer.sent_at_ms, squad::playing_id(&tx, player, squads)?, round.id],
        )?;
        tx.commit()?;
        return Ok(true);
    }
    Ok(false)
}

fn reserve_restart(
    conn: &Connection,
    round: &Round,
    clash: Clash,
    stone: Stone,
    now: i64,
    squads: bool,
) -> rusqlite::Result<bool> {
    if round.restart_of.is_some()
        || now + CLASH_SECONDS + SETTLE_SECONDS + POST_TIMEOUT >= super::final_at()
    {
        return Ok(false);
    }
    let loser = if round
        .first_correct
        .is_some_and(|a| a.player == clash.challenger)
    {
        clash.holder
    } else {
        clash.challenger
    };
    let Some(card) = cards::spend(conn, loser, Joker::LoduchandRestart, now)? else {
        return Ok(false);
    };
    close_round(conn, round.id, None, now)?;
    conn.execute(
        "INSERT INTO dd_stone_round (
            channel_id,stone,riddle,started_at,challenger,holder,challenger_squad_id,
            holder_squad_id,restart_of,restart_card
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            round.channel as i64,
            stone.key(),
            next_riddle(conn, Some(stone))?,
            now,
            clash.challenger as i64,
            clash.holder as i64,
            clash.challenger_squad_id.filter(|_| squads),
            clash.holder_squad_id.filter(|_| squads),
            round.id,
            card,
        ],
    )?;
    Ok(true)
}

fn unposted(conn: &Connection, restarts: bool) -> rusqlite::Result<Vec<Round>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM dd_stone_round WHERE closed_at IS NULL AND message_id IS NULL
         AND (restart_of IS NOT NULL)=?1 ORDER BY id",
    )?;
    stmt.query_map([restarts], Round::read)?.collect()
}

fn trigger_snap(
    conn: &Connection,
    round: &Round,
    answer: CorrectAnswer,
    now: i64,
    outcomes: &mut Vec<Outcome>,
    squads: bool,
) -> rusqlite::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dd_stone_holding WHERE holder=?1",
        [answer.player as i64],
        |row| row.get(0),
    )?;
    if count != Stone::ALL.len() as i64 {
        return Ok(false);
    }
    let ts = answer.at_ms / 1000;
    pay_holdings(conn, ts, squads)?;
    cards::record_snap(conn, answer.player, answer.squad_id, ts, round.channel)?;
    scatter(conn, now)?;
    for round in active_rounds(conn, None)?
        .into_iter()
        .filter(|round| round.clash.is_some())
    {
        close_round(conn, round.id, None, now)?;
        outcomes.push(Outcome {
            round,
            winner: None,
            earned: 0,
            snapped: false,
            scattered: true,
        });
    }
    for round in unposted(conn, false)?
        .into_iter()
        .chain(unposted(conn, true)?)
    {
        if round.clash.is_some() {
            conn.execute(
                "UPDATE dd_stone_round SET closed_at=?1,token_id=NULL WHERE id=?2",
                params![now, round.id],
            )?;
            refund_jio(conn, &round)?;
            cards::refund(conn, round.restart_card)?;
        }
    }
    Ok(true)
}

fn settle_round(
    conn: &Connection,
    round: Round,
    now: i64,
    outcomes: &mut Vec<Outcome>,
    squads: bool,
) -> rusqlite::Result<bool> {
    let mut earned = 0;
    let (winner, acquired) = if let (Some(clash), Some(stone)) = (round.clash, round.stone) {
        if let Some(answer) = round.first_correct.filter(|a| a.player == clash.challenger) {
            let changed = conn.execute(
                "UPDATE dd_stone_holding SET holder = ?1 WHERE stone = ?2 AND holder = ?3",
                params![answer.player as i64, stone.key(), clash.holder as i64],
            )?;
            if changed != 1 {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let dedupe = format!("stone:steal:{}", round.id);
            score::add(
                conn,
                answer.player,
                answer.squad_id,
                score::Kind::StoneSteal,
                75,
                answer.at_ms / 1000,
                &dedupe,
            )?;
            earned = score::paid(conn, &dedupe)?;
            (Some(answer.player), Some(answer))
        } else {
            (Some(clash.holder), None)
        }
    } else if let Some(answer) = round.first_correct {
        claim(conn, &round, answer)?;
        if round.stone.is_some() {
            earned = score::paid(conn, &format!("stone:claim:{}", round.id))?;
        }
        (Some(answer.player), round.stone.map(|_| answer))
    } else {
        (None, None)
    };
    close_round(conn, round.id, winner, now)?;
    let snapped = if let Some(answer) = acquired {
        trigger_snap(conn, &round, answer, now, outcomes, squads)?
    } else {
        false
    };
    outcomes.push(Outcome {
        round,
        winner,
        earned,
        snapped,
        scattered: false,
    });
    Ok(snapped)
}

fn finish_rounds(conn: &Connection, now_ms: i64, squads: bool) -> rusqlite::Result<Vec<Outcome>> {
    let mut outcomes = Vec::new();
    let now = now_ms / 1000;
    for round in active_rounds(conn, None)? {
        let Some(decided_at) = round.first_correct.map(|a| a.at_ms).or(round.deadline_ms) else {
            continue;
        };
        if now_ms < decided_at + SETTLE_MS {
            continue;
        }
        if let (Some(clash), Some(stone)) = (round.clash, round.stone)
            && reserve_restart(conn, &round, clash, stone, now, squads)?
        {
            continue;
        }
        if settle_round(conn, round, now, &mut outcomes, squads)? {
            break;
        }
    }
    Ok(outcomes)
}

fn pay_holdings(conn: &Connection, now: i64, squads: bool) -> rusqlite::Result<()> {
    let day = points::ist_day(now);
    for (stone, user) in holders(conn)? {
        if let Some(user) = user {
            score::add(
                conn,
                user,
                squad::playing_id(conn, user, squads)?,
                score::Kind::StoneHeld,
                15,
                now,
                &format!("stone:held:{}:{user}:{day}", stone.key()),
            )?;
        }
    }
    Ok(())
}

fn advance(conn: &mut Connection, now_ms: i64, pay: bool, squads: bool) -> rusqlite::Result<Vec<Outcome>> {
    let tx = conn.transaction()?;
    let now = now_ms / 1000;
    for round in unposted(&tx, false)?
        .into_iter()
        .filter(|round| round.started_at <= now - POST_RETRY_SECONDS)
    {
        tx.execute("DELETE FROM dd_stone_round WHERE id=?1", [round.id])?;
        refund_jio(&tx, &round)?;
        if round.clash.is_none() {
            set_next(&tx, now)?;
        }
    }
    let mut outcomes = Vec::new();
    let mut snapped = false;
    for round in unposted(&tx, true)?
        .into_iter()
        .filter(|round| round.started_at <= now - POST_RETRY_SECONDS)
    {
        let Some(parent) = round.restart_of else {
            continue;
        };
        close_round(&tx, round.id, None, now)?;
        cards::refund(&tx, round.restart_card)?;
        let original = find_round(&tx, parent)?;
        if settle_round(&tx, original, now, &mut outcomes, squads)? {
            snapped = true;
            break;
        }
    }
    if !snapped {
        outcomes.extend(finish_rounds(&tx, now_ms, squads)?);
    }
    if pay {
        pay_holdings(&tx, now, squads)?;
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

pub(super) fn can_attach(ctx: &Context, channel: u64) -> bool {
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

pub(super) async fn drop_channel(ctx: &Context, now: i64, public_only: bool) -> Option<u64> {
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
            && (!public_only || bot_can(&guild, channel, bot, Permissions::ATTACH_FILES))
    }) {
        let id = channel.id.get();
        let public_chat = everyone_permissions(&guild, channel).contains(PLAY_PERMISSIONS);
        // Configured rooms and common rooms may use member roles for access.
        let named = houses.contains(&id) || Some(id) == configured;
        if named {
            fallback.push(id);
        }
        if (public_chat || (!public_only && named))
            && let Some(rank) = activity.iter().position(|active| *active == id)
        {
            active.push((rank, id));
        }
    }
    active.sort_unstable();
    let top = &active[..active.len().min(5)];
    if public_only {
        return top.choose(&mut rand::rng()).map(|(_, id)| *id);
    }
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

pub(super) async fn send(ctx: &Context, channel: u64, message: CreateMessage) -> Option<Message> {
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

pub(super) async fn edit(ctx: &Context, channel: u64, post: u64, builder: EditMessage) -> bool {
    match tokio::time::timeout(
        Duration::from_secs(POST_TIMEOUT as u64),
        ChannelId::new(channel).edit_message(&ctx.http, MessageId::new(post), builder),
    )
    .await
    {
        Ok(Ok(_)) => true,
        Ok(Err(err)) => {
            tracing::warn!(%err, post, "doomsday stones: Discord edit failed");
            false
        }
        Err(err) => {
            tracing::warn!(%err, post, "doomsday stones: Discord edit timed out");
            false
        }
    }
}

fn resolve_after(ctx: &Context, seconds: i64) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(seconds as u64)).await;
        let now = Utc::now();
        if matches!(super::phase(now.timestamp()), Phase::Running | Phase::Final)
            && let Some(outcomes) = with_db(|conn| advance(conn, now.timestamp_millis(), false, squads_enabled()))
        {
            announce_outcomes(&ctx, outcomes).await;
        }
    });
}

async fn post_round(ctx: &Context, round: &Round) -> Option<Message> {
    let mut builder = CreateMessage::new()
        .allowed_mentions(CreateAllowedMentions::new())
        .components(vec![CreateActionRow::Buttons(vec![answer_button(), entry::event_button()])]);
    let riddle = question(&round.riddle);
    if let (Some(clash), Some(stone)) = (round.clash, round.stone) {
        let how_to_reply = if squads_enabled() && clash.has_squads() {
            "You or a squadmate can reply for your side."
        } else {
            "Both of you, tap ✍️ Answer or reply to this post."
        };
        let restart = if round.restart_of.is_some() {
            builder = builder
                .nonce(Nonce::String(format!("ddclash{:x}", round.id)))
                .enforce_nonce(true);
            "\n🔁 Loduchand Restart! Same Stone, fresh question."
        } else {
            ""
        };
        let jio = match (clash.challenger_jio, clash.holder_jio) {
            (Some(_), Some(_)) => {
                "\n📶 Jio Network Down! Both sides wait 5 seconds before answers count.".to_owned()
            }
            (Some(_), None) => format!(
                "\n📶 Jio Network Down! <@{}>'s side waits 5 seconds.",
                clash.holder
            ),
            (None, Some(_)) => format!(
                "\n📶 Jio Network Down! <@{}>'s side waits 5 seconds.",
                clash.challenger
            ),
            (None, None) => String::new(),
        };
        builder = builder
            .allowed_mentions(CreateAllowedMentions::new().users([UserId::new(clash.holder)]))
            .content(format!(
                "⚔️ **Clash for the {}**\n<@{}>, <@{}> is coming for your Stone!\n**{riddle}**\n{how_to_reply} First right answer in 3 min wins. The holder keeps it on a tie or timeout.{restart}{jio}",
                stone.name(), clash.holder, clash.challenger,
            ));
    } else if let Some(stone) = round.stone {
        builder = builder.content(format!(
            "💎 **{} drop!**\n**{riddle}**\nTap ✍️ **Answer** or type it here. First right answer in 5 min takes it.",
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
            "⚔️ **Clash token drop!**\n**{riddle}**\nTap ✍️ **Answer** or type it here. First right answer in 5 min wins a challenge against any Stone holder.",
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
    if round.restart_of.is_none() {
        with_db(|conn| abandon_unposted(conn, round, Utc::now().timestamp() + POST_RETRY_SECONDS));
    }
    None
}

async fn person(ctx: &Context, user: u64, squad_id: Option<i64>) -> art::Person {
    let squad = squad_id.filter(|_| squads_enabled()).and_then(|id| {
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

async fn announce_outcomes(ctx: &Context, outcomes: Vec<Outcome>) {
    if outcomes.iter().any(|outcome| outcome.snapped) {
        let ctx = ctx.clone();
        tokio::spawn(async move {
            tokio::join!(
                raid::release_snap_channels(&ctx),
                cards::publish_snaps(&ctx)
            );
        });
    }
    for outcome in outcomes {
        announce_outcome(ctx, outcome).await;
    }
}

async fn announce_outcome(ctx: &Context, outcome: Outcome) {
    let Outcome {
        round,
        winner,
        earned,
        snapped,
        scattered,
    } = outcome;
    let Some(post) = round.post else {
        return;
    };
    let channel = ChannelId::new(round.channel);
    let post = MessageId::new(post);
    if scattered {
        edit(
            ctx,
            channel.get(),
            post.get(),
            EditMessage::new()
                .content("💥 The Snap ended this Clash. The Stone has scattered!")
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
        return;
    }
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
    let points = if earned > 0 {
        format!(" **+{earned}** Doomsday points.")
    } else {
        " Daily cap reached.".to_owned()
    };
    if let (Some(clash), Some(stone)) = (round.clash, round.stone) {
        let mut content = if winner == clash.challenger {
            format!("⚔️ <@{winner}> steals the **{}**!{points}", stone.name())
        } else {
            format!("🛡️ <@{winner}> keeps the **{}**!", stone.name())
        };
        if squads_enabled() && let Some(answer) = round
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
                "💎 <@{winner}> claims the **{}**!{points}",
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
    if snapped {
        builder = builder.components(vec![CreateActionRow::Buttons(vec![entry::event_button()])]);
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
    if with_db(|conn| receive_answer(conn, answer, squads_enabled())) == Some(true) {
        resolve_after(ctx, SETTLE_SECONDS);
    }
}

/// The answer box was sent: it counts exactly like a reply to the post, timed
/// by when Discord received it.
pub async fn on_modal(ctx: &Context, modal: &ModalInteraction) {
    let text = modal
        .data
        .components
        .iter()
        .flat_map(|row| &row.components)
        .find_map(|input| match input {
            ActionRowComponent::InputText(field) if field.custom_id == "answer" => field.value.clone(),
            _ => None,
        })
        .unwrap_or_default();
    let text = text.trim();
    let now = Utc::now();
    let reply = if text.is_empty() || modal.guild_id.is_none() || super::phase(now.timestamp()) != Phase::Running {
        "This riddle is closed."
    } else if let Some(post) = modal.message.as_ref().map(|m| m.id.get()) {
        let answer = Answer {
            channel: modal.channel_id.get(),
            // The interaction's id is newer than the post, like a reply would be.
            message: modal.id.get(),
            reply: Some(post),
            user: modal.user.id.get(),
            text,
            sent_at_ms: modal.id.created_at().timestamp_millis(),
            now_ms: now.timestamp_millis(),
        };
        if with_db(|conn| receive_answer(conn, answer, squads_enabled())) == Some(true) {
            resolve_after(ctx, SETTLE_SECONDS);
            "✅ Correct! Locked in. The result posts in a few seconds."
        } else {
            "❌ Not it, or someone got there first. Try again!"
        }
    } else {
        "This riddle is closed."
    };
    let response = CreateInteractionResponse::Message(
        CreateInteractionResponseMessage::new().content(reply).ephemeral(true),
    );
    if let Err(err) = modal.create_response(&ctx.http, response).await {
        tracing::warn!(%err, "doomsday stones: could not answer the answer box");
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
    let squads = squads_enabled();
    let Some((status, squad_clash)) = with_db(|conn| {
        let status = challenge_status(conn, user, target, now, squads)?;
        let squad_clash = if squads && let Challenge::Holder(holder) = status {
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
    match with_db(|conn| reserve_clash(conn, channel.get(), user, target, now, squads_enabled())) {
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
    if c.data.custom_id == ANSWER {
        let field = CreateInputText::new(InputTextStyle::Short, "Your answer", "answer")
            .required(true)
            .max_length(160);
        let modal = CreateModal::new(ANSWER_FORM, "✍️ Answer the riddle")
            .components(vec![CreateActionRow::InputText(field)]);
        if let Err(err) = c.create_response(&ctx.http, CreateInteractionResponse::Modal(modal)).await {
            tracing::warn!(%err, "doomsday stones: could not open the answer box");
        }
        return true;
    }
    let grab = c.data.custom_id.strip_prefix(cards::GRAB_PREFIX).map(|id| {
        id.parse::<i64>().ok().filter(|id| *id > 0).map_or_else(
            || "This mystery card has expired.".into(),
            |id| cards::grab_response(ctx, c, id),
        )
    });
    if c.defer_ephemeral(&ctx.http).await.is_ok() {
        let text = if let Some(grab) = grab {
            grab
        } else {
            match parse_target(&c.data.custom_id) {
                Some(target) => start_from_button(ctx, c, target).await,
                None => "This Clash button has expired.".into(),
            }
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
    tokio::join!(cards::tick(ctx, now), tick_stones(ctx, now));
}

async fn tick_stones(ctx: &Context, now: i64) {
    let phase = super::phase(now);
    if !matches!(phase, Phase::Running | Phase::Final) {
        return;
    }
    if let Some(outcomes) = with_db(|conn| advance(conn, now * 1000, true, squads_enabled())) {
        announce_outcomes(ctx, outcomes).await;
    }
    if can_open(now, CLASH_SECONDS)
        && let Ok(_posts) = RESTART_POSTS.try_lock()
        && let Some(restarts) = with_db(|conn| unposted(conn, true))
    {
        for round in restarts {
            post_round(ctx, &round).await;
        }
    }
    if !can_open(now, DROP_SECONDS) || with_db(|conn| drop_due(conn, now)) != Some(true) {
        return;
    }
    let Some(channel) = drop_channel(ctx, now, false).await else {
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

    use rand::{SeedableRng, rngs::StdRng};

    use super::*;

    const HERE: u64 = 50;
    const POST: u64 = 100;
    const HOLDER: u64 = 1;
    const CHALLENGER: u64 = 2;
    const ANSWER: &str = "Which hammer?|Mjolnir|Thor's hammer";

    fn challenge_status(conn: &Connection, user: u64, target: ChallengeTarget, now: i64) -> rusqlite::Result<Challenge> {
        super::challenge_status(conn, user, target, now, true)
    }

    fn reserve_clash(conn: &mut Connection, channel: u64, user: u64, target: ChallengeTarget, now: i64) -> rusqlite::Result<Result<Round, Challenge>> {
        super::reserve_clash(conn, channel, user, target, now, true)
    }

    fn receive_answer(conn: &mut Connection, answer: Answer<'_>) -> rusqlite::Result<bool> {
        super::receive_answer(conn, answer, true)
    }

    fn advance(conn: &mut Connection, now_ms: i64, pay: bool) -> rusqlite::Result<Vec<Outcome>> {
        super::advance(conn, now_ms, pay, true)
    }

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
    fn solo_clash_ignores_existing_squad_memberships_and_representatives() {
        let mut conn = super::super::memory();
        let start = day_start();
        let rep = 3;
        squad::create(&mut conn, CHALLENGER, "Chai Crew", start).unwrap();
        let invite = squad::invite(&mut conn, CHALLENGER, rep, 5, start).unwrap();
        squad::respond(&mut conn, rep, invite, true, 5, start).unwrap();
        hold(&conn, Stone::Space, rep);
        let teammate_stone = ChallengeTarget { holder: Some(rep), ..target(Stone::Space) };
        assert_eq!(challenge_status(&conn, CHALLENGER, teammate_stone, start).unwrap(), Challenge::SquadStone);
        assert_eq!(super::challenge_status(&conn, CHALLENGER, teammate_stone, start, false).unwrap(), Challenge::Holder(rep));

        hold(&conn, Stone::Mind, HOLDER);
        let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Mind), start)
            .unwrap().unwrap();
        assert!(round.clash.unwrap().has_squads());
        post(&conn, &round, start);
        let answer = |user| Answer { reply: Some(POST), ..guess(user, (start + 1) * 1000) };
        assert!(!super::receive_answer(&mut conn, answer(rep), false).unwrap());
        assert!(super::receive_answer(&mut conn, answer(CHALLENGER), false).unwrap());
        let outcomes = super::advance(&mut conn, (start + 1) * 1000 + SETTLE_MS, false, false).unwrap();
        assert_eq!(outcomes[0].winner, Some(CHALLENGER));
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 75);
        assert_eq!(score::squad_totals(&conn).unwrap()[0].1, 0);
    }

    #[test]
    fn bank_is_well_formed_and_answers_accept_typos_and_aliases() {
        let mut questions = HashSet::new();
        assert_eq!(BANK.len(), 7);
        assert_eq!(BANK["marvel"].len(), 195);
        for category in ["classic", "bollywood", "sport", "india", "world", "internet"] {
            assert!(!BANK[category].is_empty(), "empty category {category}");
        }
        for (&category, riddles) in BANK.iter() {
            for &line in riddles {
                let prompt = question(line);
                assert!(!prompt.is_empty() && prompt.len() < 130 && !prompt.contains('—'));
                assert!(
                    questions.insert(frog_answer::normalise(prompt)),
                    "duplicate question {prompt}"
                );
                let mut answers = line.split('|').skip(1).peekable();
                let answer = answers
                    .peek()
                    .unwrap_or_else(|| panic!("no answer for {prompt}"));
                if category != "marvel" {
                    assert!(
                        (1..=3).contains(&answer.split_whitespace().count()),
                        "long answer for {prompt}"
                    );
                }
                assert!(
                    answers.all(|answer| !answer.is_empty()
                        && answer.trim() == answer
                        && correct(line, answer)),
                    "invalid answer for {prompt}"
                );
            }
        }
        assert!(questions.len() >= 495);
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
    fn picker_gives_marvel_about_thirty_percent_and_spreads_the_rest_evenly() {
        let categories: HashMap<_, _> = BANK
            .iter()
            .flat_map(|(&category, lines)| lines.iter().map(move |&line| (line, category)))
            .collect();
        let mut rng = StdRng::seed_from_u64(20261210);
        let mut totals = HashMap::<_, usize>::new();
        for _ in 0..50 {
            let mut history = HashMap::<_, RiddleUse>::new();
            for _ in 0..100 {
                let line = pick_riddle(&history, None, &mut rng).unwrap();
                *totals.entry(categories[line]).or_default() += 1;
                history.entry(question(line).to_owned()).or_default().draws += 1;
            }
        }
        for &category in BANK.keys() {
            let expected = if category == "marvel" { 0.30 } else { 0.70 / 6.0 };
            let share = totals.get(category).copied().unwrap_or_default() as f64 / 5000.0;
            assert!(
                (share - expected).abs() < 0.025,
                "{category} share: {:.1}%",
                share * 100.0
            );
        }
    }

    #[test]
    fn saved_questions_do_not_repeat_until_a_full_rotation() {
        let conn = super::super::memory();
        let mut insert = conn
            .prepare(
                "INSERT INTO dd_stone_round (channel_id, riddle, started_at, message_id, closed_at)
                 VALUES (1, ?1, 0, 1, 1)",
            )
            .unwrap();
        let bank_size = BANK.values().map(Vec::len).sum::<usize>();
        for _ in 0..2 {
            let mut drawn = HashSet::new();
            for _ in 0..bank_size {
                let line = next_riddle(&conn, None).unwrap();
                let prompt = question(line);
                assert!(drawn.insert(prompt), "repeated question {prompt}");
                insert
                    .execute([format!("{prompt}|Previously saved answer")])
                    .unwrap();
            }
        }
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
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 50);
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
        for (holder_delay, winner, steal_points) in [(0, HOLDER, 0), (1, CHALLENGER, 75)] {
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
            let score = if holder_delay == 0 { 0 } else { 75 };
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
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 30);

        hold(&conn, Stone::Space, CHALLENGER);
        advance(&mut conn, (start + 86399) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 15);
        hold(&conn, Stone::Space, HOLDER);
        advance(&mut conn, (start + 86399) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 30);
        hold(&conn, Stone::Space, CHALLENGER);
        advance(&mut conn, (start + 86400) * 1000, true).unwrap();
        advance(&mut conn, (start + 86401) * 1000, true).unwrap();
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 45);
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 30);
    }

    fn give(conn: &Connection, user: u64, joker: Joker, now: i64) {
        conn.execute(
            "INSERT INTO dd_cards (user_id,card,got_ts) VALUES (?1,?2,?3)",
            params![user as i64, joker.key(), now],
        )
        .unwrap();
    }

    #[test]
    fn chai_blocks_clashes_for_six_hours_and_mummy_cancels_once() {
        let mut conn = super::super::memory();
        let now = day_start() + 12 * 3600;
        hold(&conn, Stone::Mind, HOLDER);
        give(&conn, HOLDER, Joker::ChaiBreak, now);
        give(&conn, HOLDER, Joker::MummyKaPhone, now);
        assert!(cards::use_chai(&mut conn, HOLDER, now).unwrap());
        let target = target(Stone::Mind);
        assert_eq!(
            challenge_status(&conn, CHALLENGER, target, now + 6 * 3600 - 1).unwrap(),
            Challenge::ChaiBreak
        );
        let after_chai = now + 6 * 3600;
        assert_eq!(
            reserve_clash(&mut conn, HERE, CHALLENGER, target, after_chai)
                .unwrap()
                .unwrap_err(),
            Challenge::MummyKaPhone
        );
        assert!(cards::held(&conn, HOLDER).unwrap().is_empty());
        assert!(active_rounds(&conn, None).unwrap().is_empty());
        assert!(
            reserve_clash(
                &mut conn,
                HERE,
                CHALLENGER,
                target,
                after_chai + CLASH_COOLDOWN
            )
            .unwrap()
            .is_ok()
        );
    }

    #[test]
    fn jio_delays_opposing_answers_for_five_seconds_once_and_refunds_unposted_clashes() {
        let mut conn = super::super::memory();
        let now = day_start() + 12 * 3600;
        hold(&conn, Stone::Mind, HOLDER);
        hold(&conn, Stone::Space, HOLDER);
        give(&conn, HOLDER, Joker::JioNetworkDown, now);
        let target_mind = target(Stone::Mind);
        let pending = reserve_clash(&mut conn, HERE, CHALLENGER, target_mind, now)
            .unwrap()
            .unwrap();
        assert!(cards::held(&conn, HOLDER).unwrap().is_empty());
        abandon_unposted(&mut conn, &pending, now + 1).unwrap();
        assert_eq!(cards::held(&conn, HOLDER).unwrap(), [Joker::JioNetworkDown]);

        let round = reserve_clash(&mut conn, HERE, CHALLENGER, target_mind, now)
            .unwrap()
            .unwrap();
        assert!(round.clash.unwrap().delayed(CHALLENGER));
        assert!(!round.clash.unwrap().delayed(HOLDER));
        post(&conn, &round, now);
        let reply = |at| Answer {
            reply: Some(POST),
            ..guess(CHALLENGER, at)
        };
        assert!(!receive_answer(&mut conn, reply(now * 1000 + JIO_DELAY_MS - 1)).unwrap());
        assert!(receive_answer(&mut conn, reply(now * 1000 + JIO_DELAY_MS)).unwrap());
        let later = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Space), now + 6)
            .unwrap()
            .unwrap();
        assert!(!later.clash.unwrap().delayed(CHALLENGER));
    }

    #[test]
    fn restart_holds_the_stone_and_points_until_one_fresh_rematch_finishes() {
        let mut conn = super::super::memory();
        let now = day_start() + 12 * 3600;
        hold(&conn, Stone::Mind, HOLDER);
        give(&conn, HOLDER, Joker::LoduchandRestart, now);
        give(&conn, HOLDER, Joker::LoduchandRestart, now);
        let round = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Mind), now)
            .unwrap()
            .unwrap();
        post(&conn, &round, now);
        let reply = |at| Answer {
            reply: Some(POST),
            ..guess(CHALLENGER, at)
        };
        assert!(receive_answer(&mut conn, reply((now + 1) * 1000)).unwrap());
        assert!(
            advance(&mut conn, (now + 1) * 1000 + SETTLE_MS, false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(current_holder(&conn, Stone::Mind).unwrap(), Some(HOLDER));
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 0);
        let pending = unposted(&conn, true).unwrap();
        assert_eq!(pending.len(), 1);
        let rematch = &pending[0];
        assert_eq!(rematch.restart_of, Some(round.id));
        assert_ne!(rematch.riddle, ANSWER);
        assert_eq!(
            cards::held(&conn, HOLDER).unwrap(),
            [Joker::LoduchandRestart]
        );

        post(&conn, rematch, now + 4);
        assert!(receive_answer(&mut conn, reply((now + 5) * 1000)).unwrap());
        let outcomes = advance(&mut conn, (now + 5) * 1000 + SETTLE_MS, false).unwrap();
        assert_eq!(outcomes[0].winner, Some(CHALLENGER));
        assert_eq!(
            current_holder(&conn, Stone::Mind).unwrap(),
            Some(CHALLENGER)
        );
        assert_eq!(score::member_total(&conn, CHALLENGER).unwrap(), 75);
        assert_eq!(
            cards::held(&conn, HOLDER).unwrap(),
            [Joker::LoduchandRestart]
        );
    }

    #[test]
    fn snap_releases_captured_channels_closes_clashes_and_scatters_all_six_in_order() {
        let mut conn = super::super::memory();
        let now = day_start() + 12 * 3600;
        for stone in Stone::ALL.into_iter().filter(|stone| *stone != Stone::Soul) {
            hold(&conn, stone, HOLDER);
        }
        conn.execute(
            "INSERT INTO dd_raid_takeovers (raid_id,guild_id,channel_id,old_name,locked_name,taken_at,state)
             VALUES (1,2,3,'chat','doom-chat',?1,'held')",
            [now],
        )
        .unwrap();
        score::add(
            &conn,
            HOLDER,
            None,
            score::Kind::Damage,
            600,
            now,
            "already-capped",
        )
        .unwrap();
        assert!(!cards::has_snapped(&conn, HOLDER).unwrap());
        let clash = reserve_clash(&mut conn, HERE, CHALLENGER, target(Stone::Mind), now)
            .unwrap()
            .unwrap();
        post(&conn, &clash, now);
        set_next(&conn, now).unwrap();
        let drop = reserve_drop(&mut conn, HERE, now).unwrap().unwrap();
        assert_eq!(drop.stone, Some(Stone::Soul));
        post(&conn, &drop, now);
        assert!(receive_answer(&mut conn, guess(HOLDER, (now + 1) * 1000)).unwrap());
        let settled = now + 1 + SETTLE_SECONDS;
        let outcomes = advance(&mut conn, settled * 1000, true).unwrap();
        assert!(outcomes.iter().any(|outcome| outcome.snapped));
        assert!(
            outcomes
                .iter()
                .any(|outcome| outcome.scattered && outcome.round.id == clash.id)
        );
        assert!(active_rounds(&conn, None).unwrap().is_empty());
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 900);
        assert!(cards::has_snapped(&conn, HOLDER).unwrap());
        assert!(
            holders(&conn)
                .unwrap()
                .into_iter()
                .all(|(_, holder)| holder.is_none())
        );
        assert_eq!(
            conn.query_row("SELECT raid_id FROM dd_raid_snap_release", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM dd_snap_post", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(
            advance(&mut conn, (settled + 1) * 1000, true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(score::member_total(&conn, HOLDER).unwrap(), 900);

        let mut dropped = HashSet::new();
        for index in 0..Stone::ALL.len() {
            let (scattered, at) = next_scattered(&conn).unwrap().unwrap();
            assert_eq!(
                at,
                scatter_after(
                    settled,
                    SCATTER_FIRST_DELAY + index as i64 * SCATTER_SPACING
                )
            );
            assert!(at < settled + 24 * 3600 && awake(at));
            assert_eq!(
                reserve_drop(&mut conn, HERE, at - 1)
                    .unwrap()
                    .map(|r| r.stone),
                None
            );
            let drop = reserve_drop(&mut conn, HERE, at).unwrap().unwrap();
            assert_eq!(drop.stone, Some(scattered));
            assert!(dropped.insert(scattered));
            post(&conn, &drop, at);
            // The same winner can earn the eventual sixth Stone and snap again.
            assert!(receive_answer(&mut conn, guess(HOLDER, (at + 1) * 1000)).unwrap());
            advance(&mut conn, (at + 1 + SETTLE_SECONDS) * 1000, true).unwrap();
        }
        assert_eq!(dropped.len(), Stone::ALL.len());
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM dd_snaps WHERE user_id=?1",
                [HOLDER as i64],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        assert!(
            holders(&conn)
                .unwrap()
                .into_iter()
                .all(|(_, holder)| holder.is_none())
        );
    }
}
