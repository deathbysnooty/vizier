//! Doomsday: the December event (12 - 31 Dec 2026), timed around the film's
//! release on 18 December.
//!
//! Four teams (Avengers, X-Men, Fantastic Four, Thunderbolts) are dealt to every
//! active member. Through the month they win six Stones in chat drops, beat back
//! Doom's raids, and on 31 December fight the Final Battle together. The event
//! keeps its OWN score in `doomsday.db`; it pays the House Cup nothing (house
//! rule: no new activity pays house points).
//!
//! ONE FILE PER PART, one owner per file:
//! * `mod.rs`    config, timeline, the database, shared types (this file)
//! * `team.rs`   the draft, team roles, a member's team
//! * `score.rs`  the event's own append-only score ledger
//! * `art.rs`    every image the event posts (comic-style cards)
//! * `stones.rs` the six Stones: drops, riddles, claims, steals
//! * `raid.rs`   Doom's raids, his health bar, channel takeovers, the final battle
//! * `spoiler.rs` the Spoiler Shield for release week
//! * `finale.rs` the countdown, results and titles on 31 Dec
//! * `entry.rs`  the `/doomsday` card and its buttons, announcements, the hooks
//!
//! Every part creates its own tables through [`SCHEMAS`]; `open` runs them all.

pub mod art;
pub mod entry;
pub mod finale;
pub mod raid;
pub mod score;
pub mod spoiler;
pub mod stones;
pub mod team;

use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::Connection;

use super::control;

/// Each part's own `CREATE TABLE IF NOT EXISTS` batch.
const SCHEMAS: &[&str] = &[team::SCHEMA, score::SCHEMA, stones::SCHEMA, raid::SCHEMA, spoiler::SCHEMA, finale::SCHEMA];

static DB: OnceLock<Mutex<Connection>> = OnceLock::new();

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    for schema in SCHEMAS {
        conn.execute_batch(schema)?;
    }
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

/// Master switch. Off by default: the event starts when a mod switches it on.
pub fn enabled() -> bool {
    control::on("VIZIER_DOOMSDAY", false)
}

/// Read an IST date-time setting ("2026-12-12 20:00"), falling back to `default`.
fn ist_setting(key: &str, default: &str) -> i64 {
    control::var(key)
        .and_then(|v| super::month::parse_ist(&v))
        .or_else(|| super::month::parse_ist(default))
        .unwrap_or(0)
}

/// When the draft happens and the event opens.
pub fn starts_at() -> i64 {
    ist_setting("VIZIER_DOOMSDAY_START", "2026-12-12 20:00")
}
/// The film's release: Spoiler Shield starts here.
pub fn release_at() -> i64 {
    ist_setting("VIZIER_DOOMSDAY_RELEASE", "2026-12-18 00:00")
}
/// Spoiler Shield runs this many days from the release.
pub fn spoiler_days() -> i64 {
    control::number("VIZIER_DOOMSDAY_SPOILER_DAYS", 7) as i64
}
/// Marvel week in the existing games: the seven days before and including release week.
pub fn marvel_week() -> (i64, i64) {
    (ist_setting("VIZIER_DOOMSDAY_MARVEL_WEEK", "2026-12-15 00:00"), ist_setting("VIZIER_DOOMSDAY_MARVEL_WEEK_END", "2026-12-22 00:00"))
}
/// The Final Battle opens.
pub fn final_at() -> i64 {
    ist_setting("VIZIER_DOOMSDAY_FINAL", "2026-12-31 23:00")
}
/// Midnight: results and titles.
pub fn ends_at() -> i64 {
    ist_setting("VIZIER_DOOMSDAY_END", "2027-01-01 00:00")
}

/// Where the event posts its announcements (draft, raids, results). Falls back to
/// the house common rooms through `announce::channels_for` when unset.
pub fn channel() -> Option<u64> {
    control::id("VIZIER_DOOMSDAY_CHANNEL").filter(|id| *id != 0)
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

// --- the four teams ----------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Team {
    Avengers,
    XMen,
    FantasticFour,
    Thunderbolts,
}

impl Team {
    pub const ALL: [Team; 4] = [Team::Avengers, Team::XMen, Team::FantasticFour, Team::Thunderbolts];

    /// The key stored in the database. Never change one.
    pub fn key(self) -> &'static str {
        match self {
            Team::Avengers => "avengers",
            Team::XMen => "xmen",
            Team::FantasticFour => "ff",
            Team::Thunderbolts => "thunderbolts",
        }
    }
    pub fn from_key(key: &str) -> Option<Team> {
        Team::ALL.into_iter().find(|t| t.key() == key)
    }
    pub fn name(self) -> &'static str {
        match self {
            Team::Avengers => "Avengers",
            Team::XMen => "X-Men",
            Team::FantasticFour => "Fantastic Four",
            Team::Thunderbolts => "Thunderbolts",
        }
    }
    pub fn emoji(self) -> &'static str {
        match self {
            Team::Avengers => "🛡️",
            Team::XMen => "❌",
            Team::FantasticFour => "4️⃣",
            Team::Thunderbolts => "⚡",
        }
    }
    /// The team's colour on cards and its Discord role.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Team::Avengers => [0x2b, 0x6c, 0xff],
            Team::XMen => [0xff, 0xc4, 0x1f],
            Team::FantasticFour => [0x1f, 0xa8, 0xe0],
            Team::Thunderbolts => [0xe0, 0x3a, 0x2f],
        }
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
    pub const ALL: [Stone; 6] = [Stone::Space, Stone::Mind, Stone::Reality, Stone::Power, Stone::Time, Stone::Soul];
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
