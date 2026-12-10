//! The draft: who is on which team. OWNER: the core agent.
//! Skeleton: the table and `of`; the deal, roles and reveal are to be built.

use rusqlite::{Connection, OptionalExtension, params};

use super::Team;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_team (
        user_id INTEGER PRIMARY KEY, team TEXT NOT NULL, dealt_ts INTEGER NOT NULL);
";

/// The member's team, if they have been dealt one.
pub fn of(conn: &Connection, user: u64) -> rusqlite::Result<Option<Team>> {
    let key: Option<String> =
        conn.query_row("SELECT team FROM dd_team WHERE user_id = ?1", [user as i64], |r| r.get(0)).optional()?;
    Ok(key.as_deref().and_then(Team::from_key))
}

/// Put a member on a team (the draft, or a late joiner's first action).
pub fn set(conn: &Connection, user: u64, team: Team, ts: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dd_team (user_id, team, dealt_ts) VALUES (?1, ?2, ?3)
         ON CONFLICT (user_id) DO UPDATE SET team = excluded.team, dealt_ts = excluded.dealt_ts",
        params![user as i64, team.key(), ts],
    )?;
    Ok(())
}
