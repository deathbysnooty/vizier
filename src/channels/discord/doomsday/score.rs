//! The event's own score: an append-only ledger, one row per thing that scored,
//! with a dedupe key so a rerun never pays twice. Pays the House Cup NOTHING.

use rusqlite::{Connection, params};

use super::Team;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_score (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id INTEGER NOT NULL, team TEXT NOT NULL, kind TEXT NOT NULL,
        amount INTEGER NOT NULL, ts INTEGER NOT NULL, dedupe TEXT NOT NULL UNIQUE);
    CREATE INDEX IF NOT EXISTS dd_score_user ON dd_score (user_id);
    CREATE INDEX IF NOT EXISTS dd_score_team ON dd_score (team);
";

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
        }
    }
}

/// Write one score row. Returns false when `dedupe` was already paid.
pub fn add(conn: &Connection, user: u64, team: Team, kind: Kind, amount: i64, ts: i64, dedupe: &str) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO dd_score (user_id, team, kind, amount, ts, dedupe) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![user as i64, team.key(), kind.key(), amount, ts, dedupe],
    )?;
    Ok(n == 1)
}

/// Each team's total, highest first.
pub fn team_totals(conn: &Connection) -> rusqlite::Result<Vec<(Team, i64)>> {
    let mut out: Vec<(Team, i64)> = Team::ALL.iter().map(|t| (*t, 0)).collect();
    let mut stmt = conn.prepare("SELECT team, SUM(amount) FROM dd_score GROUP BY team")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows {
        let (key, sum) = row?;
        if let Some(slot) = out.iter_mut().find(|(t, _)| t.key() == key) {
            slot.1 = sum;
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1));
    Ok(out)
}

/// The top `limit` members by total, optionally only one kind.
pub fn top_members(conn: &Connection, kind: Option<Kind>, limit: usize) -> rusqlite::Result<Vec<(u64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, SUM(amount) AS s FROM dd_score WHERE (?1 IS NULL OR kind = ?1)
         GROUP BY user_id ORDER BY s DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![kind.map(|k| k.key()), limit as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?)))?;
    rows.collect()
}

/// One member's total.
pub fn member_total(conn: &Connection, user: u64) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COALESCE(SUM(amount),0) FROM dd_score WHERE user_id = ?1", [user as i64], |r| r.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_pays_once_and_totals_sort() {
        let conn = super::super::memory();
        assert!(add(&conn, 1, Team::XMen, Kind::Damage, 10, 0, "a").unwrap());
        assert!(!add(&conn, 1, Team::XMen, Kind::Damage, 10, 0, "a").unwrap());
        add(&conn, 2, Team::Avengers, Kind::Damage, 4, 0, "b").unwrap();
        let t = team_totals(&conn).unwrap();
        assert_eq!(t[0], (Team::XMen, 10));
        assert_eq!(t[1], (Team::Avengers, 4));
        assert_eq!(member_total(&conn, 1).unwrap(), 10);
        assert_eq!(top_members(&conn, Some(Kind::Damage), 5).unwrap()[0], (1, 10));
    }
}
