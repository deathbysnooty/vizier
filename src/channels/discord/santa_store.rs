//! Secret Santa's sign-up sheet, assignments, gifts and one-guess records.
//! A durable claim is written before each scheduled Discord delivery, so
//! restarting the bot can continue the remaining deliveries without repeats.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::error::VizierError;

pub const REVEAL_STARTED: &str = "reveal_started";
pub const NAMES_STARTED: &str = "names_started";
const DRAW_DELIVERED: &str = "draw_delivered";

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS entrants (
        user INTEGER PRIMARY KEY, name TEXT NOT NULL, likes TEXT NOT NULL,
        joined_at INTEGER NOT NULL, out INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS tokens (token TEXT PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS pairs (
        id INTEGER PRIMARY KEY AUTOINCREMENT, santa INTEGER NOT NULL, santa_name TEXT NOT NULL,
        giftee INTEGER NOT NULL UNIQUE REFERENCES entrants(user),
        token TEXT NOT NULL UNIQUE REFERENCES tokens(token), made_at INTEGER NOT NULL,
        assignment TEXT NOT NULL DEFAULT '');
    CREATE TABLE IF NOT EXISTS gifts (
        pair_id INTEGER PRIMARY KEY REFERENCES pairs(id) ON DELETE CASCADE,
        png_path TEXT NOT NULL, note TEXT NOT NULL, show_ok INTEGER NOT NULL, updated_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS pending_gifts (
        pair_id INTEGER PRIMARY KEY REFERENCES pairs(id) ON DELETE CASCADE,
        note TEXT NOT NULL, show_ok INTEGER NOT NULL, updated_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS guesses (
        giftee INTEGER PRIMARY KEY REFERENCES entrants(user),
        guessed INTEGER NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS dm_failures (
        id INTEGER PRIMARY KEY, pair_id INTEGER NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        user INTEGER NOT NULL, kind TEXT NOT NULL, error TEXT NOT NULL, at INTEGER NOT NULL);
";

static DB: OnceLock<Mutex<Store>> = OnceLock::new();

pub fn db() -> Option<&'static Mutex<Store>> {
    DB.get()
}

/// Opens `<workspace>/.runtime/santa.db`. Hold the shared lock for synchronous
/// work only, and release it before calling Discord.
pub fn open(workspace: &str) -> Result<()> {
    if DB.get().is_none() {
        let runtime = crate::utils::build_path(workspace, &[".runtime"]);
        let _ = DB.set(Mutex::new(Store::open_at(&runtime)?));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entrant {
    pub user: u64,
    pub name: String,
    pub likes: String,
    pub joined_at: i64,
    pub out: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub id: i64,
    pub santa: u64,
    pub santa_name: String,
    pub giftee: u64,
    pub giftee_name: String,
    pub likes: String,
    pub token: String,
    pub made_at: i64,
    pub dm_sent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gift {
    pub pair_id: i64,
    pub note: String,
    pub show_ok: bool,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveGift {
    Saved,
    Missing,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guess {
    pub giftee: u64,
    pub guessed: u64,
    pub at: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Post {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmFailure {
    pub pair_id: i64,
    pub user: u64,
    pub kind: String,
    pub error: String,
    pub at: i64,
}

pub struct Store {
    conn: Connection,
    images: PathBuf,
}

fn store_error(err: impl std::error::Error) -> VizierError {
    VizierError(format!("Secret Santa storage: {err}"))
}

fn read_entrant(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entrant> {
    Ok(Entrant {
        user: row.get::<_, i64>(0)? as u64,
        name: row.get(1)?,
        likes: row.get(2)?,
        joined_at: row.get(3)?,
        out: row.get(4)?,
    })
}

fn read_pair(row: &rusqlite::Row<'_>) -> rusqlite::Result<Pair> {
    Ok(Pair {
        id: row.get(0)?,
        santa: row.get::<_, i64>(1)? as u64,
        santa_name: row.get(2)?,
        giftee: row.get::<_, i64>(3)? as u64,
        giftee_name: row.get(4)?,
        likes: row.get(5)?,
        token: row.get(6)?,
        made_at: row.get(7)?,
        dm_sent: row.get(8)?,
    })
}

const PAIR_QUERY: &str = "SELECT p.id, p.santa, p.santa_name, p.giftee, e.name,
    e.likes, p.token, p.made_at, p.assignment = 'sent'
    FROM pairs p JOIN entrants e ON e.user = p.giftee";

impl Store {
    fn open_at(runtime: &Path) -> Result<Self> {
        std::fs::create_dir_all(runtime).map_err(store_error)?;
        let conn = Connection::open(runtime.join("santa.db")).map_err(store_error)?;
        let store = Self::prepare(conn, runtime)?;
        store.finish_pending_gifts()?;
        Ok(store)
    }

    #[cfg(test)]
    pub fn in_memory(workspace: &Path) -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(store_error)?;
        Self::prepare(conn, &workspace.join(".runtime"))
    }

    fn prepare(conn: Connection, runtime: &Path) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;",
        )
        .map_err(store_error)?;
        conn.execute_batch(SCHEMA).map_err(store_error)?;
        Ok(Self {
            conn,
            images: runtime.join("santa"),
        })
    }

    fn transaction(&self) -> Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate).map_err(store_error)
    }

    pub fn entrants(&self) -> Result<Vec<Entrant>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT user, name, likes, joined_at, out FROM entrants ORDER BY joined_at, user",
            )
            .map_err(store_error)?;
        let rows = stmt.query_map([], read_entrant).map_err(store_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_error)
    }

    pub fn entrant(&self, user: u64) -> Result<Option<Entrant>> {
        self.conn
            .query_row(
                "SELECT user, name, likes, joined_at, out FROM entrants WHERE user = ?1",
                [user as i64],
                read_entrant,
            )
            .optional()
            .map_err(store_error)
    }

    /// Edits likes in place, preserving the original sign-up time.
    pub fn join(&self, user: u64, name: &str, likes: &str, now: i64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "INSERT INTO entrants (user, name, likes, joined_at, out)
             SELECT ?1, ?2, ?3, ?4, 0 WHERE NOT EXISTS (SELECT 1 FROM pairs)
             ON CONFLICT(user) DO UPDATE SET name = excluded.name, likes = excluded.likes, out = 0",
                params![user as i64, name, likes, now],
            )
            .map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn leave(&self, user: u64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "UPDATE entrants SET out = 1 WHERE user = ?1 AND out = 0
             AND NOT EXISTS (SELECT 1 FROM pairs)",
                [user as i64],
            )
            .map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn pairs(&self) -> Result<Vec<Pair>> {
        Self::list_pairs(&self.conn)
    }

    fn list_pairs(conn: &Connection) -> Result<Vec<Pair>> {
        let mut stmt = conn
            .prepare(&format!("{PAIR_QUERY} ORDER BY p.id"))
            .map_err(store_error)?;
        let rows = stmt.query_map([], read_pair).map_err(store_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_error)
    }

    pub fn pair(&self, id: i64) -> Result<Option<Pair>> {
        self.conn
            .query_row(&format!("{PAIR_QUERY} WHERE p.id = ?1"), [id], read_pair)
            .optional()
            .map_err(store_error)
    }

    pub fn pair_for_giftee(&self, user: u64) -> Result<Option<Pair>> {
        self.conn
            .query_row(
                &format!("{PAIR_QUERY} WHERE p.giftee = ?1"),
                [user as i64],
                read_pair,
            )
            .optional()
            .map_err(store_error)
    }

    pub fn pair_for_token(&self, token: &str) -> Result<Option<Pair>> {
        self.conn
            .query_row(
                &format!("{PAIR_QUERY} WHERE p.token = ?1"),
                [token],
                read_pair,
            )
            .optional()
            .map_err(store_error)
    }

    pub fn draw_locked(&self) -> Result<bool> {
        Self::draw_is_locked(&self.conn)
    }

    /// Keep existing assignments when a reminder may have reached a Santa.
    pub fn lock_draw(&self, now: i64) -> Result<()> {
        self.claim(DRAW_DELIVERED, now).map(|_| ())
    }

    fn draw_is_locked(conn: &Connection) -> Result<bool> {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pairs WHERE assignment IN ('sending', 'sent'))
             OR EXISTS (SELECT 1 FROM gifts)
             OR EXISTS (SELECT 1 FROM pending_gifts)
             OR EXISTS (SELECT 1 FROM state WHERE key IN (?1, ?2) OR key GLOB 'nudge-sending:*')",
            [REVEAL_STARTED, DRAW_DELIVERED],
            |row| row.get(0),
        )
        .map_err(store_error)
    }

    pub fn draw(&self, assignments: &[(u64, u64)], now: i64) -> Result<Vec<Pair>> {
        if assignments.len() < 3 {
            return Err(VizierError(
                "Secret Santa needs at least three people.".into(),
            ));
        }
        let tx = self.transaction()?;
        if Self::draw_is_locked(&tx)? {
            return Err(VizierError("The draw is already locked.".into()));
        }
        tx.execute("DELETE FROM pairs", []).map_err(store_error)?;
        for &(santa, giftee) in assignments {
            let token = Self::new_token(&tx)?;
            let inserted = tx
                .execute(
                    "INSERT INTO pairs (santa, santa_name, giftee, token, made_at)
                 SELECT s.user, s.name, e.user, ?3, ?4 FROM entrants s, entrants e
                 WHERE s.user = ?1 AND e.user = ?2 AND s.out = 0 AND e.out = 0",
                    params![santa as i64, giftee as i64, token, now],
                )
                .map_err(store_error)?;
            if inserted == 0 {
                return Err(VizierError(
                    "One of the people in the draw has left.".into(),
                ));
            }
        }
        let pairs = Self::list_pairs(&tx)?;
        tx.commit().map_err(store_error)?;
        Ok(pairs)
    }

    fn new_token(conn: &Connection) -> Result<String> {
        loop {
            let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
            let inserted = conn
                .execute("INSERT OR IGNORE INTO tokens (token) VALUES (?1)", [&token])
                .map_err(store_error)?;
            if inserted > 0 {
                return Ok(token);
            }
        }
    }

    pub fn reassign(&self, id: i64, new_santa: u64, new_name: &str, now: i64) -> Result<Pair> {
        let tx = self.transaction()?;
        if Self::has_claim(&tx, REVEAL_STARTED)? {
            return Err(VizierError("The gifts have already been revealed.".into()));
        }
        // Keep the draw locked if replacing a recipient whose delivery may
        // have succeeded immediately before an interrupted send.
        tx.execute(
            "INSERT OR IGNORE INTO state (key, value)
             SELECT ?2, ?3 FROM pairs WHERE id = ?1 AND assignment = 'sending'",
            params![id, DRAW_DELIVERED, now],
        )
        .map_err(store_error)?;
        let token = Self::new_token(&tx)?;
        let changed = tx.execute(
            "UPDATE pairs SET santa = ?2, santa_name = ?3, token = ?4, made_at = ?5, assignment = ''
             WHERE id = ?1 AND santa <> ?2 AND giftee <> ?2
             AND NOT EXISTS (SELECT 1 FROM gifts WHERE pair_id = ?1)
             AND NOT EXISTS (SELECT 1 FROM pending_gifts WHERE pair_id = ?1)",
            params![id, new_santa as i64, new_name, token, now],
        ).map_err(store_error)?;
        if changed == 0 {
            return Err(VizierError(
                "Choose a different Santa for a pair that still needs a gift.".into(),
            ));
        }
        let pair = tx
            .query_row(&format!("{PAIR_QUERY} WHERE p.id = ?1"), [id], read_pair)
            .map_err(store_error)?;
        tx.commit().map_err(store_error)?;
        Ok(pair)
    }

    /// A pending send is treated as possibly delivered across a restart.
    pub fn claim_assignment(&self, pair: &Pair, _now: i64) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE pairs SET assignment = 'sending' WHERE id = ?1 AND token = ?2 AND assignment = ''",
            params![pair.id, pair.token],
        ).map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn record_assignment(&self, pair: &Pair, failure: Option<&str>, now: i64) -> Result<()> {
        let tx = self.transaction()?;
        let status = if failure.is_some() { "failed" } else { "sent" };
        let changed = tx.execute(
            "UPDATE pairs SET assignment = ?3 WHERE id = ?1 AND token = ?2 AND assignment = 'sending'",
            params![pair.id, pair.token, status],
        ).map_err(store_error)?;
        if changed > 0 {
            Self::write_dm_failure(&tx, pair.id, pair.santa, "assignment", failure, now)?;
            if failure.is_none() {
                tx.execute(
                    "INSERT OR IGNORE INTO state (key, value) VALUES (?1, ?2)",
                    params![DRAW_DELIVERED, now],
                )
                .map_err(store_error)?;
            }
        }
        tx.commit().map_err(store_error)
    }

    pub fn record_dm(
        &self,
        pair_id: i64,
        user: u64,
        kind: &str,
        failure: Option<&str>,
        now: i64,
    ) -> Result<()> {
        Self::write_dm_failure(&self.conn, pair_id, user, kind, failure, now)
    }

    fn write_dm_failure(
        conn: &Connection,
        pair_id: i64,
        user: u64,
        kind: &str,
        failure: Option<&str>,
        now: i64,
    ) -> Result<()> {
        if let Some(error) = failure {
            conn.execute(
                "INSERT INTO dm_failures (pair_id, user, kind, error, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![pair_id, user as i64, kind, error, now],
            ).map_err(store_error)?;
        }
        Ok(())
    }

    pub fn dm_failures(&self) -> Result<Vec<DmFailure>> {
        let mut stmt = self
            .conn
            .prepare("SELECT pair_id, user, kind, error, at FROM dm_failures ORDER BY id DESC")
            .map_err(store_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DmFailure {
                    pair_id: row.get(0)?,
                    user: row.get::<_, i64>(1)? as u64,
                    kind: row.get(2)?,
                    error: row.get(3)?,
                    at: row.get(4)?,
                })
            })
            .map_err(store_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_error)
    }

    pub fn gift(&self, pair_id: i64) -> Result<Option<Gift>> {
        self.finish_pending_gifts()?;
        self.conn
            .query_row(
                "SELECT pair_id, note, show_ok, updated_at FROM gifts WHERE pair_id = ?1",
                [pair_id],
                |row| {
                    Ok(Gift {
                        pair_id: row.get(0)?,
                        note: row.get(1)?,
                        show_ok: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(store_error)
    }

    pub fn read_gift(&self, gift: &Gift) -> Result<Vec<u8>> {
        std::fs::read(self.images.join(format!("{}.png", gift.pair_id))).map_err(store_error)
    }

    /// Stage the complete PNG before recording the save, then publish it
    /// atomically. A recorded save can finish after a restart regardless of
    /// whether the rename had already happened.
    pub fn save_gift(
        &self,
        token: &str,
        png: &[u8],
        note: &str,
        show_ok: bool,
        now: i64,
        reveal_at: i64,
    ) -> Result<SaveGift> {
        self.finish_pending_gifts()?;
        let tx = self.transaction()?;
        let id = tx
            .query_row("SELECT id FROM pairs WHERE token = ?1", [token], |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .map_err(store_error)?;
        let Some(id) = id else {
            return Ok(SaveGift::Missing);
        };
        if now >= reveal_at || Self::has_claim(&tx, REVEAL_STARTED)? {
            return Ok(SaveGift::Closed);
        }
        let stage = self.images.join(format!("{id}.pending"));
        std::fs::create_dir_all(&self.images).map_err(store_error)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.images).map_err(store_error)?;
        file.write_all(png).map_err(store_error)?;
        file.as_file().sync_all().map_err(store_error)?;
        tx.execute(
            "INSERT INTO pending_gifts (pair_id, note, show_ok, updated_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, note, show_ok, now],
        ).map_err(store_error)?;
        file.persist(&stage).map_err(store_error)?;
        tx.commit().map_err(store_error)?;
        self.finish_pending_gifts()?;
        Ok(SaveGift::Saved)
    }

    fn finish_pending_gifts(&self) -> Result<()> {
        let pending = self
            .conn
            .query_row("SELECT EXISTS (SELECT 1 FROM pending_gifts)", [], |row| {
                row.get::<_, bool>(0)
            })
            .map_err(store_error)?;
        if !pending {
            return Ok(());
        }
        let tx = self.transaction()?;
        let ids = {
            let mut query = tx
                .prepare("SELECT pair_id FROM pending_gifts")
                .map_err(store_error)?;
            let ids = query
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(store_error)?;
            ids.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(store_error)?
        };
        for id in ids {
            let stage = self.images.join(format!("{id}.pending"));
            let filename = format!("{id}.png");
            let destination = self.images.join(&filename);
            match std::fs::rename(stage, &destination) {
                Ok(()) => (),
                Err(err) if err.kind() == ErrorKind::NotFound && destination.is_file() => (),
                Err(err) => return Err(store_error(err)),
            }
            tx.execute(
                "INSERT INTO gifts (pair_id, png_path, note, show_ok, updated_at)
                 SELECT pair_id, ?2, note, show_ok, updated_at FROM pending_gifts WHERE pair_id = ?1
                 ON CONFLICT(pair_id) DO UPDATE SET
                    note = excluded.note, show_ok = excluded.show_ok, updated_at = excluded.updated_at",
                params![id, filename],
            ).map_err(store_error)?;
            tx.execute("DELETE FROM pending_gifts WHERE pair_id = ?1", [id])
                .map_err(store_error)?;
        }
        tx.commit().map_err(store_error)
    }

    pub fn guess(&self, giftee: u64, guessed: u64, now: i64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO guesses (giftee, guessed, at)
             SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM pairs WHERE giftee = ?1)
             AND EXISTS (SELECT 1 FROM state WHERE key = ?4)
             AND NOT EXISTS (SELECT 1 FROM state WHERE key = ?5)",
                params![
                    giftee as i64,
                    guessed as i64,
                    now,
                    REVEAL_STARTED,
                    NAMES_STARTED
                ],
            )
            .map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn guess_for(&self, giftee: u64) -> Result<Option<Guess>> {
        self.conn
            .query_row(
                "SELECT giftee, guessed, at FROM guesses WHERE giftee = ?1",
                [giftee as i64],
                |row| {
                    Ok(Guess {
                        giftee: row.get::<_, i64>(0)? as u64,
                        guessed: row.get::<_, i64>(1)? as u64,
                        at: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(store_error)
    }

    pub fn post(&self) -> Result<Option<Post>> {
        let value = self
            .conn
            .query_row(
                "SELECT value FROM state WHERE key = 'signup_post'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(store_error)?;
        value
            .map(|json| serde_json::from_str(&json).map_err(store_error))
            .transpose()
    }

    pub fn set_post(&self, post: Post) -> Result<()> {
        let value = serde_json::to_string(&post).map_err(store_error)?;
        self.conn
            .execute(
                "INSERT INTO state (key, value) VALUES ('signup_post', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [value],
            )
            .map_err(store_error)?;
        Ok(())
    }

    /// Reserves one timed step or one Discord delivery before it is attempted.
    pub fn claim(&self, key: &str, now: i64) -> Result<bool> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO state (key, value) VALUES (?1, ?2)",
                params![key, now],
            )
            .map(|changed| changed > 0)
            .map_err(store_error)
    }

    pub fn unclaim(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM state WHERE key = ?1", [key])
            .map_err(store_error)?;
        Ok(())
    }

    pub fn claimed(&self, key: &str) -> Result<bool> {
        Self::has_claim(&self.conn, key)
    }

    fn has_claim(conn: &Connection, key: &str) -> Result<bool> {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM state WHERE key = ?1)",
            [key],
            |row| row.get(0),
        )
        .map_err(store_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSIGNMENTS: [(u64, u64); 3] = [(1, 2), (2, 3), (3, 1)];

    fn sign_up(store: &Store) {
        for (id, name) in [(1, "Asha"), (2, "Ira"), (3, "Meera")] {
            assert!(store.join(id, name, "Books and birds", 100).unwrap());
        }
    }

    #[test]
    fn the_signups_assignments_gifts_and_guesses_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory(dir.path()).unwrap();
        let post = Post {
            guild_id: 9,
            channel_id: 8,
            message_id: 7,
        };
        store.set_post(post).unwrap();
        assert_eq!(store.post().unwrap(), Some(post));

        sign_up(&store);
        assert!(store.join(2, "Ira", "Frogs", 150).unwrap());
        assert!(store.leave(3).unwrap());
        assert!(!store.leave(3).unwrap());
        assert_eq!(store.entrants().unwrap().len(), 3);
        assert!(store.entrant(3).unwrap().unwrap().out);
        assert!(store.join(3, "Meera", "Books", 160).unwrap());

        let pair = store.draw(&ASSIGNMENTS, 200).unwrap().remove(0);
        assert_eq!(pair.santa_name, "Asha");
        assert_eq!(
            (pair.giftee_name.as_str(), pair.likes.as_str()),
            ("Ira", "Frogs")
        );
        assert_eq!(store.entrant(2).unwrap().unwrap().joined_at, 100);
        assert!(!store.leave(2).unwrap());
        assert_eq!(store.pair_for_giftee(2).unwrap(), Some(pair.clone()));

        assert_eq!(
            store
                .save_gift(&pair.token, b"first picture", "Hello", true, 300, 500)
                .unwrap(),
            SaveGift::Saved
        );
        assert_eq!(
            store
                .save_gift(
                    &pair.token,
                    b"second picture",
                    "Happy holidays",
                    false,
                    400,
                    500
                )
                .unwrap(),
            SaveGift::Saved
        );
        let gift = store.gift(pair.id).unwrap().unwrap();
        assert_eq!(
            (gift.note.as_str(), gift.show_ok, gift.updated_at),
            ("Happy holidays", false, 400)
        );
        assert_eq!(store.read_gift(&gift).unwrap(), b"second picture");
        let expected_path = dir
            .path()
            .join(".runtime/santa")
            .join(format!("{}.png", pair.id));
        assert_eq!(std::fs::read(expected_path).unwrap(), b"second picture");
        assert!(store.reassign(pair.id, 4, "Dev", 400).is_err());

        assert!(!store.guess(2, 1, 450).unwrap());
        assert_eq!(
            store
                .save_gift(&pair.token, b"too late", "", true, 500, 500)
                .unwrap(),
            SaveGift::Closed
        );
        assert!(store.claim(REVEAL_STARTED, 500).unwrap());
        assert_eq!(
            store
                .save_gift(&pair.token, b"manual reveal", "", true, 510, 600)
                .unwrap(),
            SaveGift::Closed
        );
        assert!(store.guess(2, 1, 550).unwrap());
        assert!(!store.guess(2, 3, 560).unwrap());
        assert_eq!(
            store.guess_for(2).unwrap(),
            Some(Guess {
                giftee: 2,
                guessed: 1,
                at: 550
            })
        );
        assert!(store.claim(NAMES_STARTED, 600).unwrap());
        assert!(!store.guess(3, 2, 610).unwrap());
    }

    #[test]
    fn reassigning_invalidates_the_old_link() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory(dir.path()).unwrap();
        sign_up(&store);
        let pair = store.draw(&ASSIGNMENTS, 200).unwrap().remove(0);
        assert_eq!(URL_SAFE_NO_PAD.decode(&pair.token).unwrap().len(), 32);
        assert_eq!(
            store.pair_for_token(&pair.token).unwrap(),
            Some(pair.clone())
        );
        assert!(store.pair_for_token("unknown").unwrap().is_none());
        assert!(store.reassign(pair.id, pair.giftee, "Ira", 300).is_err());

        let replacement = store.reassign(pair.id, 4, "Dev", 300).unwrap();
        assert_ne!(pair.token, replacement.token);
        assert_eq!(
            (replacement.id, replacement.santa, replacement.giftee),
            (pair.id, 4, pair.giftee)
        );
        assert!(store.pair_for_token(&pair.token).unwrap().is_none());
        assert_eq!(
            store.pair_for_token(&replacement.token).unwrap(),
            Some(replacement)
        );
        assert_eq!(
            store
                .save_gift(&pair.token, b"old Santa's picture", "", true, 310, 400)
                .unwrap(),
            SaveGift::Missing
        );
    }

    #[test]
    fn the_draw_can_only_repeat_before_an_assignment_is_delivered() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory(dir.path()).unwrap();
        sign_up(&store);
        let pair = store.draw(&ASSIGNMENTS, 100).unwrap().remove(0);
        assert!(store.claim_assignment(&pair, 110).unwrap());
        assert!(!store.claim_assignment(&pair, 111).unwrap());
        assert!(store.draw_locked().unwrap());
        assert!(store.draw(&ASSIGNMENTS, 120).is_err());
        store
            .record_assignment(&pair, Some("DMs are closed"), 130)
            .unwrap();
        assert!(!store.draw_locked().unwrap());
        assert_eq!(store.dm_failures().unwrap()[0].user, pair.santa);

        let new_pair = store.draw(&ASSIGNMENTS, 140).unwrap().remove(0);
        assert!(store.pair_for_token(&pair.token).unwrap().is_none());
        assert!(store.claim_assignment(&new_pair, 150).unwrap());
        store.record_assignment(&new_pair, None, 160).unwrap();
        assert!(store.pair(new_pair.id).unwrap().unwrap().dm_sent);

        store.reassign(new_pair.id, 4, "Dev", 170).unwrap();
        assert!(store.draw_locked().unwrap());
        assert!(store.draw(&ASSIGNMENTS, 180).is_err());
    }

    #[test]
    fn a_reminder_can_lock_the_draw() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory(dir.path()).unwrap();
        sign_up(&store);
        store.draw(&ASSIGNMENTS, 200).unwrap();
        assert!(!store.draw_locked().unwrap());
        store.lock_draw(300).unwrap();
        assert!(store.draw_locked().unwrap());
        assert!(store.draw(&ASSIGNMENTS, 310).is_err());
    }

    #[test]
    fn restart_keeps_claims_and_finishes_interrupted_gift_writes() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join(".runtime");
        let first;
        let second;
        {
            let store = Store::open_at(&runtime).unwrap();
            sign_up(&store);
            let pairs = store.draw(&ASSIGNMENTS, 200).unwrap();
            first = pairs[0].id;
            second = pairs[1].id;
            assert!(store.claim("nudge:1", 300).unwrap());
            assert!(store.claim(REVEAL_STARTED, 400).unwrap());
            assert!(!store.claim("nudge:1", 350).unwrap());
            assert!(store.claim_assignment(&pairs[0], 250).unwrap());

            std::fs::create_dir_all(&store.images).unwrap();
            for (id, suffix) in [(first, "pending"), (second, "png")] {
                std::fs::write(store.images.join(format!("{id}.{suffix}")), [id as u8]).unwrap();
                store.conn.execute(
                    "INSERT INTO pending_gifts (pair_id, note, show_ok, updated_at) VALUES (?1, 'Hi!', 1, 350)",
                    [id],
                ).unwrap();
            }
        }

        let store = Store::open_at(&runtime).unwrap();
        assert!(!store.claim("nudge:1", 450).unwrap());
        assert!(!store.claim(REVEAL_STARTED, 450).unwrap());
        assert!(
            !store
                .claim_assignment(&store.pair(first).unwrap().unwrap(), 450)
                .unwrap()
        );
        for id in [first, second] {
            let gift = store.gift(id).unwrap().unwrap();
            assert_eq!((gift.note.as_str(), gift.show_ok), ("Hi!", true));
            assert_eq!(store.read_gift(&gift).unwrap(), [id as u8]);
        }
        assert!(!store.images.join(format!("{first}.pending")).exists());
    }
}
