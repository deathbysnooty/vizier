//! Doomsday: the December event (12 - 31 Dec 2026), timed around the film's
//! release on 18 December.
//!
//! Members hunt Stones and raid Doom solo, with optional player-made squads
//! later in the event. The points ledger lives in `doomsday.db`, separate
//! from the House Cup. Each part initializes its tables in [`SCHEMAS`].

pub mod art;
pub mod cards;
pub mod entry;
pub mod finale;
pub mod raid;
pub mod score;
pub mod spoiler;
pub mod squad;
pub mod stones;

use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::Connection;
use serenity::all::{ChannelId, Context, GuildId};

use super::control;

/// Each part's own `CREATE TABLE IF NOT EXISTS` batch.
const SCHEMAS: &[&str] = &[cards::SCHEMA, 
    squad::SCHEMA,
    score::SCHEMA,
    stones::SCHEMA,
    raid::SCHEMA,
    spoiler::SCHEMA,
    finale::SCHEMA,
    entry::SCHEMA,
];

static DB: OnceLock<Mutex<Connection>> = OnceLock::new();

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    for schema in SCHEMAS {
        conn.execute_batch(schema)?;
    }
    score::migrate(conn)?;
    raid::migrate(conn)?;
    stones::migrate(conn)?;
    conn.execute("DROP TABLE IF EXISTS dd_team", [])?;
    Ok(())
}

pub fn open(workspace: &str) -> anyhow::Result<()> {
    if DB.get().is_some() {
        return Ok(());
    }
    let dir = crate::utils::build_path(workspace, &[".runtime"]);
    std::fs::create_dir_all(&dir)?;
    open_at(&dir.join("doomsday.db"))
}

pub fn open_at(path: &Path) -> anyhow::Result<()> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")?;
    init(&conn)?;
    let _ = DB.set(Mutex::new(conn));
    Ok(())
}

/// An in-memory store with every part's tables, for tests.
pub fn memory() -> Connection {
    let conn = Connection::open_in_memory().expect("memory db");
    init(&conn).expect("doomsday schema");
    conn
}

pub fn db() -> Option<&'static Mutex<Connection>> {
    DB.get()
}

// --- config & timeline (all panel settings, registered in control/catalog.rs) -----

/// Whether squads exist at all. Off by default (owner, 10 Dec: "everyone for
/// themselves"): no squad buttons, posts, rule text, cards or page sections
/// while off. Switching it on later brings squads in from VIZIER_DOOMSDAY_SQUADS_AT.
pub fn squads_enabled() -> bool {
    control::on("VIZIER_DOOMSDAY_SQUADS", false)
}

/// Master switch. Off by default: the event starts when a mod switches it on.
pub fn enabled() -> bool {
    control::on("VIZIER_DOOMSDAY", false)
}

/// Read an IST date-time setting ("2026-12-12 20:00"), falling back to `default`.
fn ist_setting(value: Option<String>, default: &str) -> i64 {
    value
        .and_then(|v| super::month::parse_ist(&v))
        .or_else(|| super::month::parse_ist(default))
        .unwrap_or(0)
}

/// When solo play opens.
pub fn starts_at() -> i64 {
    ist_setting(control::var("VIZIER_DOOMSDAY_START"), "2026-12-10 19:30")
}
/// When members can start forming squads.
pub fn squads_at() -> i64 {
    ist_setting(
        control::var("VIZIER_DOOMSDAY_SQUADS_AT"),
        "2026-12-19 20:00",
    )
}

pub fn squad_size() -> usize {
    control::number("VIZIER_DOOMSDAY_SQUAD_SIZE", 5).clamp(1, 5) as usize
}

pub fn squads_open(now: i64) -> bool {
    squads_enabled() && now >= squads_at() && matches!(phase(now), Phase::Running | Phase::Final)
}

pub fn squad_renames_close_at() -> i64 {
    super::month::parse_ist("2026-12-27 00:00").unwrap_or(0)
}

/// The film's release: Spoiler Shield starts here.
pub fn release_at() -> i64 {
    ist_setting(control::var("VIZIER_DOOMSDAY_RELEASE"), "2026-12-18 00:00")
}
/// Spoiler Shield runs this many days from the release.
pub fn spoiler_days() -> i64 {
    control::number("VIZIER_DOOMSDAY_SPOILER_DAYS", 7) as i64
}
/// Marvel week in the existing games: the seven days before and including release week.
pub fn marvel_week() -> (i64, i64) {
    (
        ist_setting(
            control::var("VIZIER_DOOMSDAY_MARVEL_WEEK"),
            "2026-12-15 00:00",
        ),
        ist_setting(
            control::var("VIZIER_DOOMSDAY_MARVEL_WEEK_END"),
            "2026-12-22 00:00",
        ),
    )
}
/// The Final Battle opens.
pub fn final_at() -> i64 {
    ist_setting(control::var("VIZIER_DOOMSDAY_FINAL"), "2026-12-31 23:00")
}
/// Midnight: results and titles.
pub fn ends_at() -> i64 {
    ist_setting(control::var("VIZIER_DOOMSDAY_END"), "2027-01-01 00:00")
}

/// Where the event posts its announcements. Falls back to the house common rooms.
pub fn channel() -> Option<u64> {
    control::id("VIZIER_DOOMSDAY_CHANNEL").filter(|id| *id != 0)
}

pub(super) fn event_guild(ctx: &Context) -> Option<GuildId> {
    let guilds = ctx.cache.guilds();
    let configured = [channel(), control::id("VIZIER_HOUSE_CHANNEL")];
    for channel in configured.into_iter().flatten().filter(|&id| id != 0) {
        let channel = ChannelId::new(channel);
        for &guild in &guilds {
            if ctx
                .cache
                .guild(guild)
                .is_some_and(|entry| entry.channels.contains_key(&channel))
            {
                return Some(guild);
            }
        }
    }
    guilds.first().copied()
}

pub(super) fn on_member_departure(ctx: &Context, guild: GuildId, user: u64, now: i64) {
    if now < ends_at()
        && event_guild(ctx) == Some(guild)
        && let Some(store) = db()
        && let Err(err) = squad::depart(&mut store.lock(), user, now)
    {
        tracing::warn!(%err, "doomsday: couldn't remove departing member from their squad");
    }
}

/// Which phase the event is in at `now`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Off,
    Before,
    Running,
    Final,
    Over,
}

pub fn phase(now: i64) -> Phase {
    phase_at(enabled(), starts_at(), final_at(), ends_at(), now)
}

pub fn phase_at(on: bool, start: i64, fin: i64, end: i64, now: i64) -> Phase {
    if !on {
        Phase::Off
    } else if now < start {
        Phase::Before
    } else if now < fin {
        Phase::Running
    } else if now < end {
        Phase::Final
    } else {
        Phase::Over
    }
}

/// The six Stones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stone {
    Space,
    Mind,
    Reality,
    Power,
    Time,
    Soul,
}

impl Stone {
    pub const ALL: [Stone; 6] = [
        Stone::Space,
        Stone::Mind,
        Stone::Reality,
        Stone::Power,
        Stone::Time,
        Stone::Soul,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Stone::Space => "space",
            Stone::Mind => "mind",
            Stone::Reality => "reality",
            Stone::Power => "power",
            Stone::Time => "time",
            Stone::Soul => "soul",
        }
    }
    pub fn from_key(key: &str) -> Option<Stone> {
        Stone::ALL.into_iter().find(|s| s.key() == key)
    }
    pub fn name(self) -> &'static str {
        match self {
            Stone::Space => "Space Stone",
            Stone::Mind => "Mind Stone",
            Stone::Reality => "Reality Stone",
            Stone::Power => "Power Stone",
            Stone::Time => "Time Stone",
            Stone::Soul => "Soul Stone",
        }
    }
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Stone::Space => [0x2f, 0x7b, 0xff],
            Stone::Mind => [0xff, 0xd2, 0x2e],
            Stone::Reality => [0xe0, 0x22, 0x2e],
            Stone::Power => [0x9b, 0x3c, 0xff],
            Stone::Time => [0x22, 0xc5, 0x5e],
            Stone::Soul => [0xff, 0x8a, 0x1f],
        }
    }
}

/// The mystery (Joker) cards. Dropped face-down; the grab flips one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Joker {
    /// "YOU JUST GOT HUANGED": the trap, -25. Never held.
    Huang,
    /// Your Stones can't be Clashed for 6 hours.
    ChaiBreak,
    /// Cancels one Clash started against you.
    MummyKaPhone,
    /// In your next Clash the opponent's answers count only after 5 s.
    JioNetworkDown,
    /// Re-roll one lost Clash.
    LoduchandRestart,
}

impl Joker {
    pub const ALL: [Joker; 5] = [Joker::Huang, Joker::ChaiBreak, Joker::MummyKaPhone, Joker::JioNetworkDown, Joker::LoduchandRestart];
    pub fn key(self) -> &'static str {
        match self {
            Joker::Huang => "huang",
            Joker::ChaiBreak => "chai_break",
            Joker::MummyKaPhone => "mummy_ka_phone",
            Joker::JioNetworkDown => "jio_network_down",
            Joker::LoduchandRestart => "loduchand_restart",
        }
    }
    pub fn from_key(key: &str) -> Option<Joker> {
        Joker::ALL.into_iter().find(|j| j.key() == key)
    }
    pub fn name(self) -> &'static str {
        match self {
            Joker::Huang => "YOU JUST GOT HUANGED",
            Joker::ChaiBreak => "Chai Break",
            Joker::MummyKaPhone => "Mummy Ka Phone",
            Joker::JioNetworkDown => "Jio Network Down",
            Joker::LoduchandRestart => "Loduchand Restart",
        }
    }
    pub fn emoji(self) -> &'static str {
        match self {
            Joker::Huang => "🧥",
            Joker::ChaiBreak => "☕",
            Joker::MummyKaPhone => "📱",
            Joker::JioNetworkDown => "📶",
            Joker::LoduchandRestart => "🔁",
        }
    }
    /// One line for rules, cards and the stats page.
    pub fn effect(self) -> &'static str {
        match self {
            Joker::Huang => "Trap! -25 points, shown to everyone.",
            Joker::ChaiBreak => "Your Stones can't be Clashed for 6 hours.",
            Joker::MummyKaPhone => "Cancels one Clash started against you.",
            Joker::JioNetworkDown => "Your next Clash opponent's answers lag 5 seconds.",
            Joker::LoduchandRestart => "Re-roll one lost Clash.",
        }
    }
}
