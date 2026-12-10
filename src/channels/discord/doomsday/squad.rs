//! Player-made squads. Membership changes never move points in the ledger.

use std::sync::LazyLock;

use anyhow::{Result, ensure};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, Row, params};

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_squad (
        id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, colour INTEGER NOT NULL,
        owner INTEGER NOT NULL, dissolved_ts INTEGER);
    CREATE TABLE IF NOT EXISTS dd_squad_member (
        user_id INTEGER PRIMARY KEY, squad_id INTEGER NOT NULL, joined_ts INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS dd_squad_roster ON dd_squad_member (squad_id, joined_ts);
    CREATE TABLE IF NOT EXISTS dd_squad_invite (
        id INTEGER PRIMARY KEY AUTOINCREMENT, squad_id INTEGER NOT NULL,
        user_id INTEGER NOT NULL, ts INTEGER NOT NULL, UNIQUE (squad_id, user_id));
    CREATE INDEX IF NOT EXISTS dd_squad_invitee ON dd_squad_invite (user_id, ts);
";

const PALETTE: [u32; 12] = [
    0x54a7ff, 0xffc354, 0xef686e, 0x53d5ab, 0xb394ff, 0xf184b8, 0x72e1ed, 0xef9852, 0xbbdb68,
    0x798bff, 0xffdb97, 0xc69775,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Squad {
    pub id: i64,
    pub name: String,
    pub colour: [u8; 3],
    pub owner: u64,
}

pub(super) fn read(row: &Row<'_>) -> rusqlite::Result<Squad> {
    let [_, r, g, b] = row.get::<_, u32>(2)?.to_be_bytes();
    Ok(Squad {
        id: row.get(0)?,
        name: row.get(1)?,
        colour: [r, g, b],
        owner: row.get::<_, i64>(3)? as u64,
    })
}

pub fn of(conn: &Connection, user: u64) -> rusqlite::Result<Option<Squad>> {
    conn.query_row(
        "SELECT s.id, s.name, s.colour, s.owner FROM dd_squad s
         JOIN dd_squad_member m ON m.squad_id=s.id WHERE m.user_id=?1 AND s.dissolved_ts IS NULL",
        [user as i64],
        read,
    )
    .optional()
}

pub fn id_of(conn: &Connection, user: u64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT squad_id FROM dd_squad_member WHERE user_id=?1",
        [user as i64],
        |row| row.get(0),
    )
    .optional()
}

/// Squad membership used for new gameplay and score credit in the current mode.
pub(super) fn playing_id(
    conn: &Connection,
    user: u64,
    squads_enabled: bool,
) -> rusqlite::Result<Option<i64>> {
    if squads_enabled { id_of(conn, user) } else { Ok(None) }
}

pub fn roster(conn: &Connection, id: i64) -> rusqlite::Result<Vec<u64>> {
    let mut stmt = conn.prepare(
        "SELECT user_id FROM dd_squad_member WHERE squad_id=?1 ORDER BY joined_ts,user_id",
    )?;
    stmt.query_map([id], |row| Ok(row.get::<_, i64>(0)? as u64))?
        .collect()
}

#[derive(Debug)]
pub struct Notice(pub &'static str);

impl std::fmt::Display for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Notice {}

fn clean_name(name: &str) -> Result<String> {
    static IGNORABLE: LazyLock<std::result::Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"\p{Default_Ignorable_Code_Point}"));
    static BLOCKED: LazyLock<std::result::Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)[@＠<>*_`~|\\#]|://|\bmailto:|\bwww[.。．｡]|\b[\p{{L}}\p{{N}}\-]+[.。．｡](?:[\p{{L}}]{{2,63}}|xn--[a-z0-9\-]+)\b|\b(?:\d{{1,3}}[.]){{3}}\d{{1,3}}\b|\b(?:{})\b",
            crate::channels::discord::roast_build::SLURS,
        ))
    });
    let visible = IGNORABLE
        .as_ref()
        .map_err(|err| anyhow::anyhow!("{err}"))?
        .replace_all(name, "");
    let cleaned = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(
        (3..=24).contains(&cleaned.chars().count()),
        Notice("Squad names need 3 to 24 characters.")
    );
    ensure!(
        !cleaned.chars().any(char::is_control)
            && !BLOCKED
                .as_ref()
                .map_err(|err| anyhow::anyhow!("{err}"))?
                .is_match(&cleaned),
        Notice("Keep the squad name clean. Use plain text without @, links or slurs."),
    );
    Ok(cleaned)
}

pub fn create(conn: &mut Connection, owner: u64, name: &str, ts: i64) -> Result<Squad> {
    let name = clean_name(name)?;
    let tx = conn.transaction()?;
    ensure!(
        id_of(&tx, owner)?.is_none(),
        Notice("You're already in a squad.")
    );
    let sequence: i64 = tx.query_row("SELECT COALESCE(MAX(id),0) FROM dd_squad", [], |row| {
        row.get(0)
    })?;
    let colour = PALETTE[sequence as usize % PALETTE.len()];
    tx.execute(
        "INSERT INTO dd_squad (name,colour,owner) VALUES (?1,?2,?3)",
        params![name, colour, owner as i64],
    )?;
    let id = tx.last_insert_rowid();
    join(&tx, id, owner, ts)?;
    tx.commit()?;
    let [_, r, g, b] = colour.to_be_bytes();
    Ok(Squad {
        id,
        name,
        colour: [r, g, b],
        owner,
    })
}

fn join(conn: &Connection, squad: i64, user: u64, ts: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dd_squad_member (user_id,squad_id,joined_ts) VALUES (?1,?2,?3)",
        params![user as i64, squad, ts],
    )?;
    conn.execute(
        "DELETE FROM dd_squad_invite WHERE user_id=?1",
        [user as i64],
    )?;
    Ok(())
}

pub fn rename(conn: &Connection, owner: u64, id: i64, name: &str, ts: i64) -> Result<()> {
    ensure!(
        ts < super::squad_renames_close_at(),
        Notice("Squad names are locked after 26 Dec IST.")
    );
    let name = clean_name(name)?;
    let count = conn.execute(
        "UPDATE dd_squad SET name=?1 WHERE id=?2 AND owner=?3 AND dissolved_ts IS NULL",
        params![name, id, owner as i64],
    )?;
    ensure!(count == 1, Notice("Only the squad owner can rename it."));
    Ok(())
}

fn check_space(conn: &Connection, id: i64, max: usize) -> Result<()> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dd_squad_member WHERE squad_id=?1",
        [id],
        |row| row.get(0),
    )?;
    ensure!(count < max as i64, Notice("That squad is full."));
    Ok(())
}

pub fn invite(
    conn: &mut Connection,
    inviter: u64,
    target: u64,
    max: usize,
    ts: i64,
) -> Result<i64> {
    let tx = conn.transaction()?;
    let id = id_of(&tx, inviter)?.ok_or(Notice("Join or create a squad first."))?;
    ensure!(
        id_of(&tx, target)?.is_none(),
        Notice("That member already has a squad.")
    );
    check_space(&tx, id, max)?;
    let count = tx.execute(
        "INSERT OR IGNORE INTO dd_squad_invite (squad_id,user_id,ts) VALUES (?1,?2,?3)",
        params![id, target as i64, ts],
    )?;
    ensure!(
        count == 1,
        Notice("They already have an invite to this squad.")
    );
    let id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(id)
}

pub fn invitations(
    conn: &Connection,
    user: u64,
    limit: usize,
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT i.id, s.name FROM dd_squad_invite i JOIN dd_squad s ON s.id=i.squad_id
         WHERE i.user_id=?1 AND s.dissolved_ts IS NULL ORDER BY i.ts DESC, i.id DESC LIMIT ?2",
    )?;
    stmt.query_map(params![user as i64, limit as i64], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect()
}

pub fn respond(
    conn: &mut Connection,
    target: u64,
    invite: i64,
    accept: bool,
    max: usize,
    ts: i64,
) -> Result<Option<Squad>> {
    let tx = conn.transaction()?;
    let squad = tx.query_row(
        "SELECT s.id,s.name,s.colour,s.owner FROM dd_squad s JOIN dd_squad_invite i ON s.id=i.squad_id
         WHERE i.id=?1 AND i.user_id=?2 AND s.dissolved_ts IS NULL",
        params![invite, target as i64],
        read,
    ).optional()?.ok_or(Notice("That invite is gone. Open Squads for your current invites."))?;
    if accept {
        ensure!(
            id_of(&tx, target)?.is_none(),
            Notice("You're already in a squad.")
        );
        check_space(&tx, squad.id, max)?;
        join(&tx, squad.id, target, ts)?;
    } else {
        tx.execute("DELETE FROM dd_squad_invite WHERE id=?1", [invite])?;
    }
    tx.commit()?;
    Ok(accept.then_some(squad))
}

pub fn leave(conn: &mut Connection, user: u64, id: i64, now: i64) -> Result<()> {
    let tx = conn.transaction()?;
    let squad = of(&tx, user)?
        .filter(|s| s.id == id)
        .ok_or(Notice("You're no longer in that squad."))?;
    remove_from_squad(&tx, user, &squad, now)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn depart(conn: &mut Connection, user: u64, now: i64) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    if let Some(squad) = of(&tx, user)? {
        remove_from_squad(&tx, user, &squad, now)?;
    }
    tx.execute(
        "DELETE FROM dd_squad_invite WHERE user_id=?1",
        [user as i64],
    )?;
    tx.commit()
}

fn remove_from_squad(
    conn: &Connection,
    user: u64,
    squad: &Squad,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM dd_squad_member WHERE user_id=?1",
        [user as i64],
    )?;
    if squad.owner == user {
        let successor: Option<i64> = conn.query_row(
            "SELECT user_id FROM dd_squad_member WHERE squad_id=?1 ORDER BY joined_ts,user_id LIMIT 1",
            [squad.id],
            |row| row.get(0),
        ).optional()?;
        if let Some(owner) = successor {
            conn.execute(
                "UPDATE dd_squad SET owner=?1 WHERE id=?2",
                params![owner, squad.id],
            )?;
        } else {
            conn.execute(
                "UPDATE dd_squad SET dissolved_ts=?1 WHERE id=?2",
                params![now, squad.id],
            )?;
            conn.execute("DELETE FROM dd_squad_invite WHERE squad_id=?1", [squad.id])?;
        }
    }
    Ok(())
}

pub fn kick(conn: &Connection, owner: u64, id: i64, target: u64) -> Result<()> {
    ensure!(owner != target, Notice("Use Leave squad to leave."));
    ensure!(
        of(conn, owner)?.is_some_and(|s| s.id == id && s.owner == owner),
        Notice("Only the squad owner can kick members."),
    );
    let count = conn.execute(
        "DELETE FROM dd_squad_member WHERE user_id=?1 AND squad_id=?2",
        params![target as i64, id],
    )?;
    ensure!(count == 1, Notice("That member isn't in your squad."));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_filter_mentions_links_slurs_and_invisible_obfuscation() {
        for rejected in [
            "ab",
            "Longer than twenty-four characters",
            "@ Doom",
            "Ⓐ＠B",
            "www.example.com",
            "example.in",
            "n\u{200b}igger squad",
        ] {
            assert!(clean_name(rejected).is_err(), "{rejected}");
        }
        assert_eq!(clean_name("  Chai  Patrol  🫖 ").unwrap(), "Chai Patrol 🫖");
    }

    #[test]
    fn membership_limit_invites_owner_transfer_and_dissolution() {
        let mut conn = super::super::memory();
        let squad = create(&mut conn, 10, "Chai Patrol", 1).unwrap();
        assert!(create(&mut conn, 10, "Another squad", 1).is_err());
        let first = invite(&mut conn, 10, 11, 2, 2).unwrap();
        let second = invite(&mut conn, 10, 12, 2, 2).unwrap();
        assert!(respond(&mut conn, 12, first, true, 2, 3).is_err());
        assert_eq!(
            respond(&mut conn, 11, first, true, 2, 3).unwrap(),
            Some(squad.clone())
        );
        assert!(respond(&mut conn, 12, second, true, 2, 3).is_err());
        assert!(kick(&conn, 11, squad.id, 10).is_err());
        leave(&mut conn, 10, squad.id, 4).unwrap();
        assert_eq!(of(&conn, 11).unwrap().unwrap().owner, 11);
        assert_eq!(
            respond(&mut conn, 12, second, true, 2, 5)
                .unwrap()
                .unwrap()
                .id,
            squad.id
        );
        kick(&conn, 11, squad.id, 12).unwrap();
        let pending = invite(&mut conn, 11, 12, 2, 6).unwrap();
        leave(&mut conn, 11, squad.id, 7).unwrap();
        assert!(respond(&mut conn, 12, pending, true, 2, 8).is_err());
        assert!(roster(&conn, squad.id).unwrap().is_empty());
        let next = create(&mut conn, 11, "New squad", 9).unwrap();
        assert_ne!(squad.id, next.id);
        assert_ne!(squad.colour, next.colour);
    }

    #[test]
    fn doomsday_server_departure_clears_invites_and_can_dissolve_squad() {
        let mut conn = super::super::memory();
        let squad = create(&mut conn, 10, "Chai Patrol", 1).unwrap();
        let invite = invite(&mut conn, 10, 11, 5, 2).unwrap();
        depart(&mut conn, 11, 3).unwrap();
        assert!(respond(&mut conn, 11, invite, true, 5, 4).is_err());
        depart(&mut conn, 10, 5).unwrap();
        assert!(super::super::score::squad_totals(&conn).unwrap().is_empty());
        assert!(roster(&conn, squad.id).unwrap().is_empty());
    }

    #[test]
    fn decline_is_final_and_the_rename_cutoff_is_inclusive() {
        let mut conn = super::super::memory();
        let squad = create(&mut conn, 10, "Chai Patrol", 1).unwrap();
        let id = invite(&mut conn, 10, 11, 5, 2).unwrap();
        assert_eq!(respond(&mut conn, 11, id, false, 5, 3).unwrap(), None);
        assert!(respond(&mut conn, 11, id, true, 5, 4).is_err());
        let cutoff = super::super::squad_renames_close_at();
        rename(&conn, 10, squad.id, "Chai Force", cutoff - 1).unwrap();
        assert!(rename(&conn, 10, squad.id, "Last Minute", cutoff).is_err());
        assert_eq!(of(&conn, 10).unwrap().unwrap().name, "Chai Force");
    }
}
