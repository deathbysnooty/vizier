//! The event's own score: an append-only ledger, one row per thing that scored,
//! with a dedupe key so a rerun never pays twice. Pays the House Cup NOTHING.

use rusqlite::{Connection, OptionalExtension, named_params};

use super::super::month::IST_OFFSET;
use super::squad::{self, Squad};

pub const DAILY_CAP: i64 = 600;
const DAY: i64 = 24 * 60 * 60;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_score (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id INTEGER NOT NULL, squad_id INTEGER, kind TEXT NOT NULL,
        amount INTEGER NOT NULL, ts INTEGER NOT NULL, dedupe TEXT NOT NULL UNIQUE);
    CREATE INDEX IF NOT EXISTS dd_score_user ON dd_score (user_id);
";

/// Preserve scores from the pre-squad schema as solo points.
pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let old: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('dd_score') WHERE name='team')",
        [],
        |row| row.get(0),
    )?;
    if old {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "ALTER TABLE dd_score RENAME TO dd_score_old; DROP INDEX IF EXISTS dd_score_user;",
        )?;
        tx.execute_batch(SCHEMA)?;
        tx.execute_batch(
            "INSERT INTO dd_score (id,user_id,kind,amount,ts,dedupe)
             SELECT id,user_id,kind,amount,ts,dedupe FROM dd_score_old;
             DROP TABLE dd_score_old;",
        )?;
        tx.commit()?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS dd_score_squad ON dd_score (squad_id);
         CREATE INDEX IF NOT EXISTS dd_score_user_ts ON dd_score (user_id, ts);",
    )?;
    Ok(())
}

/// What scored. Stored as text; add a kind, never rename one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Damage dealt to Doom in a raid.
    Damage,
    /// Claiming a Stone from a drop.
    StoneClaim,
    /// Winning a Stone off someone in a clash.
    StoneSteal,
    /// Holding Stones: paid per Stone per day held.
    StoneHeld,
    /// Winning back a channel Doom took.
    Liberation,
    /// The Final Battle (counts double).
    Final,
    /// A raid's outcome: 60 won / 20 lost, for each person who hit.
    RaidOutcome,
    /// The Snap: all six Stones held at once (outside the daily cap).
    Snap,
    /// Grabbing a good mystery card.
    Card,
    /// YOU JUST GOT HUANGED: the trap card (negative).
    Huang,
    /// The winning squad's Final Battle bonus.
    SquadBonus,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Damage => "damage",
            Kind::StoneClaim => "stone_claim",
            Kind::StoneSteal => "stone_steal",
            Kind::StoneHeld => "stone_held",
            Kind::Liberation => "liberation",
            Kind::Final => "final",
            Kind::RaidOutcome => "raid_outcome",
            Kind::Snap => "snap",
            Kind::Card => "card",
            Kind::Huang => "huang",
            Kind::SquadBonus => "squad_bonus",
        }
    }

    fn uses_daily_cap(self) -> bool {
        !matches!(self, Self::Final | Self::Snap | Self::SquadBonus)
    }
}

fn ist_day_bounds(ts: i64) -> (i64, i64) {
    let elapsed = (ts.rem_euclid(DAY) + IST_OFFSET).rem_euclid(DAY);
    (
        ts.saturating_sub(elapsed),
        ts.saturating_add(DAY - 1 - elapsed),
    )
}

// The positive capped points already earned. Huang still subtracts from the
// score, and does not restore any of the day's earning allowance.
macro_rules! daily_usage_sql {
    () => {
        "SELECT COALESCE(SUM(amount), 0) FROM dd_score
         WHERE user_id = :user AND ts BETWEEN :start AND :last AND amount > 0
           AND kind NOT IN ('final', 'snap', 'squad_bonus')"
    };
}

/// Points already used from this member's daily cap at the supplied IST date.
pub fn daily_cap_used(conn: &Connection, user: u64, ts: i64) -> rusqlite::Result<i64> {
    let (start, last) = ist_day_bounds(ts);
    conn.query_row(
        daily_usage_sql!(),
        named_params! { ":user": user as i64, ":start": start, ":last": last },
        |row| row.get(0),
    )
}

/// Write one score row. Returns false when `dedupe` was already paid.
/// A capped award can be clipped to zero. The row still records the event.
pub fn add(
    conn: &Connection,
    user: u64,
    squad_id: Option<i64>,
    kind: Kind,
    amount: i64,
    ts: i64,
    dedupe: &str,
) -> rusqlite::Result<bool> {
    let (start, last) = ist_day_bounds(ts);
    let n = conn.execute(
        concat!(
            "INSERT OR IGNORE INTO dd_score (user_id, squad_id, kind, amount, ts, dedupe)
             SELECT :user, :squad, :kind,
                    CASE WHEN :uses_cap AND :amount > 0 THEN MIN(:amount, MAX(0, :cap - (",
            daily_usage_sql!(),
            "))) ELSE :amount END, :ts, :dedupe"
        ),
        named_params! {
            ":user": user as i64, ":squad": squad_id, ":kind": kind.key(),
            ":amount": amount, ":ts": ts, ":dedupe": dedupe, ":start": start,
            ":last": last, ":cap": DAILY_CAP, ":uses_cap": kind.uses_daily_cap(),
        },
    )?;
    Ok(n == 1)
}

pub(super) fn paid(conn: &Connection, dedupe: &str) -> rusqlite::Result<i64> {
    Ok(conn
        .query_row(
            "SELECT amount FROM dd_score WHERE dedupe = ?1",
            [dedupe],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default())
}

/// Active squads ranked by points credited to them when earned.
pub fn squad_totals(conn: &Connection) -> rusqlite::Result<Vec<(Squad, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT s.id,s.name,s.colour,s.owner,COALESCE(SUM(p.amount),0) AS total
         FROM dd_squad s LEFT JOIN dd_score p ON p.squad_id=s.id
         WHERE s.dissolved_ts IS NULL GROUP BY s.id ORDER BY total DESC,s.id",
    )?;
    stmt.query_map([], |row| Ok((squad::read(row)?, row.get(4)?)))?
        .collect()
}

/// The top `limit` members by total, optionally only one kind.
pub fn top_members(
    conn: &Connection,
    kind: Option<Kind>,
    limit: usize,
) -> rusqlite::Result<Vec<(u64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, SUM(amount) AS s FROM dd_score WHERE user_id > 0 AND (?1 IS NULL OR kind = ?1)
         GROUP BY user_id ORDER BY s DESC, user_id LIMIT ?2",
    )?;
    let rows = stmt.query_map((kind.map(Kind::key), limit as i64), |r| {
        Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?))
    })?;
    rows.collect()
}

/// One member's total.
pub fn member_total(conn: &Connection, user: u64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(amount),0) FROM dd_score WHERE user_id = ?1 AND user_id > 0",
        [user as i64],
        |r| r.get(0),
    )
}

/// A member's position in the same order as the solo standings.
pub fn member_rank(conn: &Connection, user: u64) -> rusqlite::Result<Option<usize>> {
    conn.query_row(
        "WITH ranked AS (
             SELECT user_id, ROW_NUMBER() OVER (ORDER BY SUM(amount) DESC,user_id) AS position
             FROM dd_score WHERE user_id > 0 GROUP BY user_id
         ) SELECT position FROM ranked WHERE user_id=?1",
        [user as i64],
        |row| Ok(row.get::<_, i64>(0)? as usize),
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doomsday_daily_cap_clips_one_ist_day_across_kinds_and_resets_at_midnight() {
        let conn = super::super::memory();
        let midnight = crate::channels::discord::month::parse_ist("2026-12-18 00:00").unwrap();
        for (key, kind, amount) in [
            ("damage", Kind::Damage, 405),
            ("outcome", Kind::RaidOutcome, 60),
            ("steal", Kind::StoneSteal, 75),
            ("liberated", Kind::Liberation, 50),
            ("claim", Kind::StoneClaim, 50),
            ("held", Kind::StoneHeld, 15),
        ] {
            assert!(add(&conn, 1, None, kind, amount, midnight - 2, key).unwrap());
        }
        assert_eq!(paid(&conn, "claim").unwrap(), 10);
        assert_eq!(paid(&conn, "held").unwrap(), 0);
        assert!(!add(&conn, 1, None, Kind::StoneHeld, 15, midnight, "held").unwrap());
        assert!(
            add(
                &conn,
                1,
                None,
                Kind::StoneHeld,
                15,
                midnight,
                "held-tomorrow"
            )
            .unwrap()
        );
        assert!(
            add(
                &conn,
                2,
                None,
                Kind::StoneHeld,
                15,
                midnight - 1,
                "held-other"
            )
            .unwrap()
        );
        assert_eq!(daily_cap_used(&conn, 1, midnight - 1).unwrap(), DAILY_CAP);
        assert_eq!(daily_cap_used(&conn, 1, midnight).unwrap(), 15);
        assert_eq!(daily_cap_used(&conn, 2, midnight - 1).unwrap(), 15);
    }

    #[test]
    fn doomsday_final_snap_and_squad_bonus_bypass_daily_cap_and_huang_still_pays_negative() {
        let mut conn = super::super::memory();
        let squad = squad::create(&mut conn, 1, "Chai Force", 0).unwrap();
        for (key, user, kind, amount) in [
            ("ordinary", 1, Kind::Damage, 600),
            ("trap", 1, Kind::Huang, -25),
            ("good-card", 1, Kind::Card, 10),
            ("final", 1, Kind::Final, 500),
            ("snap", 1, Kind::Snap, 300),
            ("bonus", 0, Kind::SquadBonus, 300),
        ] {
            assert!(add(&conn, user, Some(squad.id), kind, amount, 0, key).unwrap());
        }
        assert_eq!(paid(&conn, "trap").unwrap(), -25);
        assert_eq!(paid(&conn, "good-card").unwrap(), 0);
        assert_eq!(daily_cap_used(&conn, 1, 0).unwrap(), DAILY_CAP);
        assert_eq!(top_members(&conn, None, 5).unwrap(), [(1, 1_375)]);
        assert_eq!(member_rank(&conn, 0).unwrap(), None);
        assert_eq!(member_total(&conn, 0).unwrap(), 0);
        assert_eq!(squad_totals(&conn).unwrap(), [(squad, 1_675)]);
    }

    #[test]
    fn score_stays_with_squad_at_write_time_and_dedupe_pays_once() {
        let mut conn = super::super::memory();
        assert!(add(&conn, 1, None, Kind::Damage, 10, 0, "a").unwrap());
        let squad = squad::create(&mut conn, 1, "Chai Force", 1).unwrap();
        assert!(!add(&conn, 1, Some(squad.id), Kind::Damage, 10, 1, "a").unwrap());
        let invitation = squad::invite(&mut conn, 1, 2, 5, 2).unwrap();
        squad::respond(&mut conn, 2, invitation, true, 5, 2).unwrap();
        add(&conn, 2, Some(squad.id), Kind::Damage, 4, 3, "b").unwrap();
        squad::leave(&mut conn, 2, squad.id, 4).unwrap();
        let new_squad = squad::create(&mut conn, 2, "New Force", 5).unwrap();
        add(&conn, 2, Some(new_squad.id), Kind::Damage, 6, 6, "c").unwrap();
        assert_eq!(squad_totals(&conn).unwrap(), [(new_squad, 6), (squad, 4)]);
        assert_eq!(member_total(&conn, 1).unwrap(), 10);
        assert_eq!(
            top_members(&conn, Some(Kind::Damage), 5).unwrap(),
            [(1, 10), (2, 10)]
        );
        assert_eq!(member_rank(&conn, 2).unwrap(), Some(2));
        assert_eq!(member_rank(&conn, 3).unwrap(), None);
    }

    #[test]
    fn migration_keeps_old_scores_and_their_dedupe_keys() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE dd_score (
                id INTEGER PRIMARY KEY AUTOINCREMENT,user_id INTEGER NOT NULL,team TEXT NOT NULL,
                kind TEXT NOT NULL,amount INTEGER NOT NULL,ts INTEGER NOT NULL,dedupe TEXT NOT NULL UNIQUE
             );
             CREATE INDEX dd_score_user ON dd_score (user_id);
             INSERT INTO dd_score VALUES (1,2,'xmen','damage',9,4,'once');",
        ).unwrap();
        super::super::init(&conn).unwrap();
        super::super::init(&conn).unwrap();
        assert_eq!(member_total(&conn, 2).unwrap(), 9);
        assert!(!add(&conn, 2, None, Kind::Damage, 5, 4, "once").unwrap());
        assert!(squad_totals(&conn).unwrap().is_empty());
    }
}
