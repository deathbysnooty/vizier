//! Secret Santa's sign-up sheet, assignments, gifts and one-guess records.
//! A durable claim is written before each scheduled Discord delivery, so
//! restarting the bot can continue the remaining deliveries without repeats.

use std::collections::{HashMap, HashSet};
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

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS entrants (
        user INTEGER PRIMARY KEY, name TEXT NOT NULL, likes TEXT NOT NULL,
        joined_at INTEGER NOT NULL, out INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS tokens (token TEXT PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS pairs (
        id INTEGER PRIMARY KEY AUTOINCREMENT, santa INTEGER NOT NULL, santa_name TEXT NOT NULL,
        giftee INTEGER NOT NULL UNIQUE REFERENCES entrants(user),
        token TEXT NOT NULL UNIQUE REFERENCES tokens(token), made_at INTEGER NOT NULL,
        assignment TEXT NOT NULL DEFAULT '', batch TEXT NOT NULL DEFAULT 'first');
    CREATE INDEX IF NOT EXISTS pairs_santa ON pairs(santa);
    CREATE TABLE IF NOT EXISTS gifts (
        pair_id INTEGER PRIMARY KEY REFERENCES pairs(id) ON DELETE CASCADE,
        png_path TEXT NOT NULL, note TEXT NOT NULL, show_ok INTEGER NOT NULL, updated_at INTEGER NOT NULL,
        gif TEXT);
    CREATE TABLE IF NOT EXISTS pending_gifts (
        pair_id INTEGER PRIMARY KEY REFERENCES pairs(id) ON DELETE CASCADE,
        note TEXT NOT NULL, show_ok INTEGER NOT NULL, updated_at INTEGER NOT NULL,
        gif TEXT);
    CREATE TABLE IF NOT EXISTS guesses (
        giftee INTEGER PRIMARY KEY REFERENCES entrants(user),
        guessed INTEGER NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS dm_failures (
        id INTEGER PRIMARY KEY, pair_id INTEGER NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        user INTEGER NOT NULL, kind TEXT NOT NULL, error TEXT NOT NULL, at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS fallback_dm_failures (
        user INTEGER PRIMARY KEY REFERENCES entrants(user), error TEXT NOT NULL, at INTEGER NOT NULL);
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
    pub batch: String,
    pub splice_eligible: bool,
    pub change_notice: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawResult {
    AlreadyRun,
    TooFew,
    Drawn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gift {
    pub pair_id: i64,
    pub note: String,
    pub show_ok: bool,
    pub updated_at: i64,
    pub gif: Option<String>,
}

pub struct GiftDraft<'a> {
    pub png: &'a [u8],
    pub note: &'a str,
    pub show_ok: bool,
    pub gif: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveGift {
    Saved,
    Missing,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GiftDelivery {
    SendingGift,
    GifPending,
    SendingGif,
    Done,
}

impl GiftDelivery {
    fn value(self) -> &'static str {
        match self {
            Self::SendingGift => "sending-gift",
            Self::GifPending => "gif-pending",
            Self::SendingGif => "sending-gif",
            Self::Done => "done",
        }
    }

    fn from_value(value: &str) -> Self {
        match value {
            "sending-gift" => Self::SendingGift,
            "gif-pending" => Self::GifPending,
            "sending-gif" => Self::SendingGif,
            // Gifts without a GIF and existing claims use timestamps.
            _ => Self::Done,
        }
    }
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
        batch: row.get(9)?,
        splice_eligible: row.get(10)?,
        change_notice: row.get(11)?,
    })
}

const UNDRAWN: &str =
    "NOT EXISTS (SELECT 1 FROM pairs p WHERE p.santa = e.user OR p.giftee = e.user)";

const SPLICE_ELIGIBLE: &str = "p.batch <> 'spliced'
    AND NOT EXISTS (SELECT 1 FROM gifts WHERE pair_id = p.id)
    AND NOT EXISTS (SELECT 1 FROM pending_gifts WHERE pair_id = p.id)
    AND NOT EXISTS (SELECT 1 FROM state WHERE key = 'spliced-santa:' || p.santa)";

fn pair_query() -> String {
    format!(
        "SELECT p.id, p.santa, p.santa_name, p.giftee, e.name,
            e.likes, p.token, p.made_at, p.assignment = 'sent', p.batch, ({SPLICE_ELIGIBLE}),
            p.assignment = 'change'
         FROM pairs p JOIN entrants e ON e.user = p.giftee"
    )
}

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
        let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)
            .map_err(store_error)?;
        tx.execute_batch(SCHEMA).map_err(store_error)?;
        for (table, column, migration) in [
            (
                "pairs",
                "batch",
                "ALTER TABLE pairs ADD COLUMN batch TEXT NOT NULL DEFAULT 'first'",
            ),
            ("gifts", "gif", "ALTER TABLE gifts ADD COLUMN gif TEXT"),
            (
                "pending_gifts",
                "gif",
                "ALTER TABLE pending_gifts ADD COLUMN gif TEXT",
            ),
        ] {
            let has_column = tx
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
                    [table, column],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(store_error)?;
            if !has_column {
                tx.execute(migration, []).map_err(store_error)?;
            }
        }
        tx.commit().map_err(store_error)?;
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

    pub fn waiting(&self) -> Result<Vec<Entrant>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT e.user, e.name, e.likes, e.joined_at, e.out FROM entrants e
                 WHERE e.out = 0 AND {UNDRAWN} ORDER BY e.joined_at, e.user"
            ))
            .map_err(store_error)?;
        let rows = stmt.query_map([], read_entrant).map_err(store_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_error)
    }

    pub fn is_drawn(&self, user: u64) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM pairs WHERE santa = ?1 OR giftee = ?1)",
                [user as i64],
                |row| row.get(0),
            )
            .map_err(store_error)
    }

    /// Edits likes in place. Someone who left gets a new sign-up time on rejoining.
    pub fn join(&self, user: u64, name: &str, likes: &str, now: i64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                "INSERT INTO entrants (user, name, likes, joined_at, out)
             SELECT ?1, ?2, ?3, ?4, 0
             WHERE NOT EXISTS (SELECT 1 FROM pairs WHERE santa = ?1 OR giftee = ?1)
             ON CONFLICT(user) DO UPDATE SET name = excluded.name, likes = excluded.likes,
                 joined_at = CASE WHEN entrants.out = 1 THEN excluded.joined_at ELSE entrants.joined_at END,
                 out = 0",
                params![user as i64, name, likes, now],
            )
            .map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn leave(&self, user: u64) -> Result<bool> {
        let changed = self
            .conn
            .execute(
                &format!(
                    "UPDATE entrants AS e SET out = 1 WHERE e.user = ?1 AND e.out = 0 AND {UNDRAWN}"
                ),
                [user as i64],
            )
            .map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn pairs(&self) -> Result<Vec<Pair>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{} ORDER BY p.id", pair_query()))
            .map_err(store_error)?;
        let rows = stmt.query_map([], read_pair).map_err(store_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_error)
    }

    pub fn pair(&self, id: i64) -> Result<Option<Pair>> {
        self.conn
            .query_row(
                &format!("{} WHERE p.id = ?1", pair_query()),
                [id],
                read_pair,
            )
            .optional()
            .map_err(store_error)
    }

    pub fn pair_for_giftee(&self, user: u64) -> Result<Option<Pair>> {
        self.conn
            .query_row(
                &format!("{} WHERE p.giftee = ?1", pair_query()),
                [user as i64],
                read_pair,
            )
            .optional()
            .map_err(store_error)
    }

    pub fn pair_for_token(&self, token: &str) -> Result<Option<Pair>> {
        self.conn
            .query_row(
                &format!("{} WHERE p.token = ?1", pair_query()),
                [token],
                read_pair,
            )
            .optional()
            .map_err(store_error)
    }

    pub fn has_pairs(&self) -> Result<bool> {
        Self::have_pairs(&self.conn)
    }

    fn have_pairs(conn: &Connection) -> Result<bool> {
        conn.query_row("SELECT EXISTS (SELECT 1 FROM pairs)", [], |row| row.get(0))
            .map_err(store_error)
    }

    /// Records the attempt and appends the cycle in the same transaction.
    pub fn attempt_draw(
        &self,
        key: Option<&str>,
        late_batch: &str,
        assignments: &[(u64, u64)],
        now: i64,
    ) -> Result<DrawResult> {
        let tx = self.transaction()?;
        if let Some(key) = key
            && !Self::claim_step(&tx, key, now)?
        {
            return Ok(DrawResult::AlreadyRun);
        }
        if Self::has_claim(&tx, REVEAL_STARTED)? {
            return Err(VizierError("The gifts have already been revealed.".into()));
        }
        if assignments.len() < 3 {
            tx.commit().map_err(store_error)?;
            return Ok(DrawResult::TooFew);
        }
        let batch = if Self::have_pairs(&tx)? {
            late_batch
        } else {
            "first"
        };
        Self::validate_cycle(&tx, assignments)?;
        for &(santa, giftee) in assignments {
            Self::insert_pair(&tx, santa, giftee, batch, now)?;
        }
        tx.commit().map_err(store_error)?;
        Ok(DrawResult::Drawn)
    }

    fn validate_cycle(conn: &Connection, assignments: &[(u64, u64)]) -> Result<()> {
        let giftees: HashMap<_, _> = assignments.iter().copied().collect();
        let first = assignments[0].0;
        let mut current = first;
        let mut seen = HashSet::new();
        let invalid_cycle = || VizierError("Secret Santa assignments must form one cycle.".into());
        while seen.insert(current) {
            current = *giftees.get(&current).ok_or_else(invalid_cycle)?;
        }
        if current != first || seen.len() != assignments.len() {
            return Err(invalid_cycle());
        }
        for user in seen {
            if !Self::is_waiting(conn, user)? {
                return Err(VizierError(
                    "Someone in the draw is no longer waiting. Try drawing again.".into(),
                ));
            }
        }
        Ok(())
    }

    fn is_waiting(conn: &Connection, user: u64) -> Result<bool> {
        conn.query_row(
            &format!(
                "SELECT EXISTS (
                SELECT 1 FROM entrants e WHERE e.user = ?1 AND e.out = 0 AND {UNDRAWN}
            )"
            ),
            [user as i64],
            |row| row.get(0),
        )
        .map_err(store_error)
    }

    fn insert_pair(
        conn: &Connection,
        santa: u64,
        giftee: u64,
        batch: &str,
        now: i64,
    ) -> Result<()> {
        let token = Self::new_token(conn)?;
        conn.execute(
            "INSERT INTO pairs (santa, santa_name, giftee, token, made_at, batch)
             SELECT user, name, ?2, ?3, ?4, ?5 FROM entrants WHERE user = ?1",
            params![santa as i64, giftee as i64, token, now, batch],
        )
        .map_err(store_error)?;
        Ok(())
    }

    /// Inserts a waiting entrant into an unsaved pair, preserving its drawing link.
    pub fn splice(&self, user: u64, pair_id: Option<i64>, now: i64) -> Result<bool> {
        let tx = self.transaction()?;
        if Self::has_claim(&tx, REVEAL_STARTED)? {
            return Err(VizierError("The gifts have already been revealed.".into()));
        }
        if !Self::is_waiting(&tx, user)? {
            return Err(VizierError(
                "Choose an entrant still waiting to be drawn.".into(),
            ));
        }
        let edge = tx
            .query_row(
                &format!(
                    "SELECT p.id, p.santa, p.giftee FROM pairs p
                    WHERE (?1 IS NULL OR p.id = ?1) AND {SPLICE_ELIGIBLE}
                    ORDER BY random() LIMIT 1"
                ),
                [pair_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(store_error)?;
        let Some((id, santa, giftee)) = edge else {
            if pair_id.is_some() {
                return Err(VizierError(
                    "Choose a pair without a saved gift or a previous splice.".into(),
                ));
            }
            return Ok(false);
        };
        tx.execute(
            "UPDATE pairs SET giftee = ?2, batch = 'spliced', assignment = 'change'
             WHERE id = ?1",
            params![id, user as i64],
        )
        .map_err(store_error)?;
        Self::insert_pair(&tx, user, giftee as u64, "spliced", now)?;
        Self::claim_step(&tx, &format!("spliced-santa:{santa}"), now)?;
        tx.commit().map_err(store_error)?;
        Ok(true)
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
            .query_row(
                &format!("{} WHERE p.id = ?1", pair_query()),
                [id],
                read_pair,
            )
            .map_err(store_error)?;
        tx.commit().map_err(store_error)?;
        Ok(pair)
    }

    /// A pending send is treated as possibly delivered across a restart.
    pub fn claim_assignment(&self, pair: &Pair, _now: i64) -> Result<bool> {
        let (queued, sending) = if pair.change_notice {
            ("change", "change-sending")
        } else {
            ("", "sending")
        };
        let changed = self
            .conn
            .execute(
                "UPDATE pairs SET assignment = ?5
             WHERE id = ?1 AND token = ?2 AND giftee = ?3 AND assignment = ?4",
                params![pair.id, pair.token, pair.giftee as i64, queued, sending],
            )
            .map_err(store_error)?;
        Ok(changed > 0)
    }

    pub fn record_assignment(&self, pair: &Pair, failure: Option<&str>, now: i64) -> Result<()> {
        let tx = self.transaction()?;
        let status = if failure.is_some() { "failed" } else { "sent" };
        let (sending, kind) = if pair.change_notice {
            ("change-sending", "change")
        } else {
            ("sending", "assignment")
        };
        let changed = tx
            .execute(
                "UPDATE pairs SET assignment = ?5
             WHERE id = ?1 AND token = ?2 AND giftee = ?3 AND assignment = ?4",
                params![pair.id, pair.token, pair.giftee as i64, sending, status],
            )
            .map_err(store_error)?;
        if changed > 0 {
            Self::write_dm_failure(&tx, pair.id, pair.santa, kind, failure, now)?;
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

    pub fn record_fallback_dm(&self, user: u64, failure: Option<&str>, now: i64) -> Result<()> {
        if let Some(error) = failure {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO fallback_dm_failures (user, error, at) VALUES (?1, ?2, ?3)",
                    params![user as i64, error, now],
                )
                .map_err(store_error)?;
        }
        Ok(())
    }

    pub fn dm_failures(&self) -> Result<Vec<DmFailure>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT user, kind, error, at, id FROM dm_failures
                 UNION ALL
                 SELECT user, 'reveal', error, at, user FROM fallback_dm_failures
                 ORDER BY at DESC, id DESC",
            )
            .map_err(store_error)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DmFailure {
                    user: row.get::<_, i64>(0)? as u64,
                    kind: row.get(1)?,
                    error: row.get(2)?,
                    at: row.get(3)?,
                })
            })
            .map_err(store_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(store_error)
    }

    pub fn gift(&self, pair_id: i64) -> Result<Option<Gift>> {
        self.finish_pending_gifts()?;
        self.conn
            .query_row(
                "SELECT pair_id, note, show_ok, updated_at, gif FROM gifts WHERE pair_id = ?1",
                [pair_id],
                |row| {
                    Ok(Gift {
                        pair_id: row.get(0)?,
                        note: row.get(1)?,
                        show_ok: row.get(2)?,
                        updated_at: row.get(3)?,
                        gif: row.get(4)?,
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
        draft: GiftDraft<'_>,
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
        file.write_all(draft.png).map_err(store_error)?;
        file.as_file().sync_all().map_err(store_error)?;
        tx.execute(
            "INSERT INTO pending_gifts (pair_id, note, show_ok, updated_at, gif)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, draft.note, draft.show_ok, now, draft.gif],
        )
        .map_err(store_error)?;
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
                "INSERT INTO gifts (pair_id, png_path, note, show_ok, updated_at, gif)
                 SELECT pair_id, ?2, note, show_ok, updated_at, gif
                 FROM pending_gifts WHERE pair_id = ?1
                 ON CONFLICT(pair_id) DO UPDATE SET
                    note = excluded.note, show_ok = excluded.show_ok, updated_at = excluded.updated_at,
                    gif = excluded.gif",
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
        Self::claim_step(&self.conn, key, now)
    }

    fn claim_step(conn: &Connection, key: &str, now: i64) -> Result<bool> {
        conn.execute(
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

    pub fn gift_delivery(&self, key: &str) -> Result<Option<GiftDelivery>> {
        self.conn
            .query_row("SELECT value FROM state WHERE key = ?1", [key], |row| {
                let value: String = row.get(0)?;
                Ok(GiftDelivery::from_value(&value))
            })
            .optional()
            .map_err(store_error)
    }

    pub fn claim_gift_delivery(&self, key: &str) -> Result<bool> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO state (key, value) VALUES (?1, ?2)",
                params![key, GiftDelivery::SendingGift.value()],
            )
            .map(|changed| changed > 0)
            .map_err(store_error)
    }

    pub fn set_gift_delivery(&self, key: &str, status: GiftDelivery) -> Result<()> {
        self.conn
            .execute(
                "UPDATE state SET value = ?2 WHERE key = ?1",
                params![key, status.value()],
            )
            .map(|_| ())
            .map_err(store_error)
    }

    pub fn step_time(&self, key: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM state WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()
            .map_err(store_error)
    }

    pub fn update_step_time(&self, key: &str, now: i64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO state (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, now],
            )
            .map_err(store_error)?;
        Ok(())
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
    const LATE_BATCH: &str = "late 2026-12-11";

    fn sign_up(store: &Store) {
        for (id, name) in [(1, "Asha"), (2, "Ira"), (3, "Meera")] {
            assert!(store.join(id, name, "Books and birds", 100).unwrap());
        }
    }

    fn first_pairs(store: &Store, now: i64) -> Vec<Pair> {
        assert_eq!(
            store
                .attempt_draw(None, LATE_BATCH, &ASSIGNMENTS, now)
                .unwrap(),
            DrawResult::Drawn
        );
        store.pairs().unwrap()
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

        let pair = first_pairs(&store, 200).remove(0);
        assert_eq!(pair.santa_name, "Asha");
        assert_eq!(
            (pair.giftee_name.as_str(), pair.likes.as_str()),
            ("Ira", "Frogs")
        );
        assert_eq!(store.entrant(2).unwrap().unwrap().joined_at, 100);
        assert!(!store.leave(2).unwrap());
        assert_eq!(store.pair_for_giftee(2).unwrap(), Some(pair.clone()));

        let gif = "https://media.tenor.com/christmas.gif";
        assert_eq!(
            store
                .save_gift(
                    &pair.token,
                    GiftDraft {
                        png: b"first picture",
                        note: "Hello",
                        show_ok: true,
                        gif: Some(gif),
                    },
                    300,
                    500,
                )
                .unwrap(),
            SaveGift::Saved
        );
        let first_gift = store.gift(pair.id).unwrap().unwrap();
        assert_eq!(first_gift.gif.as_deref(), Some(gif));
        assert_eq!(store.read_gift(&first_gift).unwrap(), b"first picture");
        assert_eq!(
            store
                .save_gift(
                    &pair.token,
                    GiftDraft {
                        png: b"second picture",
                        note: "Happy holidays",
                        show_ok: false,
                        gif: None,
                    },
                    400,
                    500,
                )
                .unwrap(),
            SaveGift::Saved
        );
        let gift = store.gift(pair.id).unwrap().unwrap();
        assert_eq!(
            (gift.note.as_str(), gift.show_ok, gift.updated_at),
            ("Happy holidays", false, 400)
        );
        assert_eq!(gift.gif, None);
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
                .save_gift(
                    &pair.token,
                    GiftDraft {
                        png: b"too late",
                        note: "",
                        show_ok: true,
                        gif: None,
                    },
                    500,
                    500,
                )
                .unwrap(),
            SaveGift::Closed
        );
        assert!(store.claim(REVEAL_STARTED, 500).unwrap());
        assert_eq!(
            store
                .save_gift(
                    &pair.token,
                    GiftDraft {
                        png: b"manual reveal",
                        note: "",
                        show_ok: true,
                        gif: None,
                    },
                    510,
                    600,
                )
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
        let pair = first_pairs(&store, 200).remove(0);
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
                .save_gift(
                    &pair.token,
                    GiftDraft {
                        png: b"old Santa's picture",
                        note: "",
                        show_ok: true,
                        gif: None,
                    },
                    310,
                    400,
                )
                .unwrap(),
            SaveGift::Missing
        );
    }

    #[test]
    fn a_draw_is_fixed_even_if_an_assignment_is_undelivered() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory(dir.path()).unwrap();
        sign_up(&store);
        let pair = first_pairs(&store, 100).remove(0);
        assert!(store.claim_assignment(&pair, 110).unwrap());
        assert!(!store.claim_assignment(&pair, 111).unwrap());
        assert!(
            store
                .attempt_draw(None, LATE_BATCH, &ASSIGNMENTS, 120)
                .is_err()
        );
        store
            .record_assignment(&pair, Some("DMs are closed"), 130)
            .unwrap();
        assert_eq!(store.dm_failures().unwrap()[0].user, pair.santa);
        assert!(
            store
                .attempt_draw(None, LATE_BATCH, &ASSIGNMENTS, 140)
                .is_err()
        );
        assert_eq!(store.pair_for_token(&pair.token).unwrap(), Some(pair));
    }

    #[test]
    fn a_daily_draw_only_adds_waiting_entrants_and_does_not_repeat_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join(".runtime");
        let key = "draw:late:2026-12-11";
        let first;
        {
            let store = Store::open_at(&runtime).unwrap();
            sign_up(&store);
            first = first_pairs(&store, 200);
            assert!(first.iter().all(|pair| pair.batch == "first"));
            for id in 4..=6 {
                assert!(store.join(id, "Late", "Painting", 210).unwrap());
            }
            assert!(store.leave(4).unwrap());
            assert!(!store.is_drawn(4).unwrap());
            assert!(store.join(4, "Late", "Painting", 215).unwrap());
            assert_eq!(store.entrant(4).unwrap().unwrap().joined_at, 215);
            assert!(!store.leave(1).unwrap());
            assert!(
                store
                    .attempt_draw(Some(key), LATE_BATCH, &[(1, 4), (4, 5), (5, 1)], 220)
                    .is_err()
            );
            assert!(!store.claimed(key).unwrap());
            assert_eq!(
                store
                    .attempt_draw(Some(key), LATE_BATCH, &[(4, 5), (5, 6), (6, 4)], 225)
                    .unwrap(),
                DrawResult::Drawn
            );
            assert!(store.is_drawn(4).unwrap());
            assert!(!store.leave(4).unwrap());
            assert!(!store.join(4, "Late", "Changes", 230).unwrap());
            assert!(store.waiting().unwrap().is_empty());
        }
        let store = Store::open_at(&runtime).unwrap();
        for id in 7..=9 {
            assert!(store.join(id, "Next", "Crayons", 240).unwrap());
        }
        assert_eq!(
            store
                .attempt_draw(Some(key), LATE_BATCH, &[(7, 8), (8, 9), (9, 7)], 245)
                .unwrap(),
            DrawResult::AlreadyRun
        );
        let pairs = store.pairs().unwrap();
        assert_eq!(&pairs[..3], first);
        assert_eq!(pairs.len(), 6);
        assert!(pairs[3..].iter().all(|pair| pair.batch == LATE_BATCH));
        assert_eq!(store.waiting().unwrap().len(), 3);
    }

    #[test]
    fn splices_keep_the_cycle_and_tokens_except_for_the_new_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory(dir.path()).unwrap();
        sign_up(&store);
        let first = first_pairs(&store, 200);
        let (saved, chosen, other) = (&first[0], &first[1], &first[2]);
        assert_eq!(
            store
                .save_gift(
                    &saved.token,
                    GiftDraft {
                        png: b"picture",
                        note: "Enjoy!",
                        show_ok: true,
                        gif: None,
                    },
                    210,
                    500,
                )
                .unwrap(),
            SaveGift::Saved
        );
        assert!(store.claim_assignment(chosen, 215).unwrap());
        store.record_assignment(chosen, None, 220).unwrap();
        for id in 4..=6 {
            assert!(store.join(id, "Late", "Painting", 230).unwrap());
        }
        assert!(store.splice(4, Some(saved.id), 240).is_err());
        assert!(store.splice(4, Some(chosen.id), 250).unwrap());
        let changed = store.pair_for_token(&chosen.token).unwrap().unwrap();
        let new = store.pair_for_giftee(chosen.giftee).unwrap().unwrap();
        assert_eq!((changed.santa, changed.giftee), (chosen.santa, 4));
        assert_eq!((new.santa, new.giftee), (4, chosen.giftee));
        assert_ne!(new.token, chosen.token);
        assert_ne!(new.token, saved.token);
        assert_ne!(new.token, other.token);
        assert_eq!(changed.batch, "spliced");
        assert_eq!(new.batch, "spliced");
        assert!(changed.change_notice);
        assert!(!new.change_notice);
        assert!(!changed.splice_eligible);
        assert!(!new.splice_eligible);
        assert!(!store.claim_assignment(chosen, 255).unwrap());
        assert!(store.claim_assignment(&changed, 255).unwrap());
        store
            .record_assignment(&changed, Some("Closed DMs"), 260)
            .unwrap();
        assert_eq!(store.dm_failures().unwrap()[0].kind, "change");
        assert!(store.claim_assignment(&new, 260).unwrap());
        store.record_assignment(&new, None, 265).unwrap();
        assert!(store.splice(5, Some(chosen.id), 270).is_err());
        assert!(store.splice(5, Some(new.id), 270).is_err());
        assert!(store.splice(5, None, 280).unwrap());
        assert_eq!(
            store.pair_for_token(&other.token).unwrap().unwrap().giftee,
            5
        );
        assert!(!store.splice(6, None, 290).unwrap());
        assert_eq!(store.waiting().unwrap()[0].user, 6);
        assert_eq!(store.waiting().unwrap().len(), 1);

        let pairs = store.pairs().unwrap();
        let cycle: HashMap<_, _> = pairs.iter().map(|pair| (pair.santa, pair.giftee)).collect();
        assert_eq!(pairs.len(), 5);
        assert_eq!(cycle.len(), 5);
        let mut seen = HashSet::new();
        let mut user = 1;
        for _ in 0..pairs.len() {
            assert!(seen.insert(user));
            user = cycle[&user];
        }
        assert_eq!(user, 1);
        assert_eq!(seen, HashSet::from([1, 2, 3, 4, 5]));
        assert!(store.gift(saved.id).unwrap().is_some());
        store
            .record_fallback_dm(6, Some("Closed DMs"), 300)
            .unwrap();
        let failures = store.dm_failures().unwrap();
        assert_eq!((failures[0].user, failures[0].kind.as_str()), (6, "reveal"));
    }

    #[test]
    fn preexisting_assignments_keep_their_tokens_and_become_the_first_batch() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join(".runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        {
            let conn = Connection::open(runtime.join("santa.db")).unwrap();
            let old_schema = SCHEMA.replace(", batch TEXT NOT NULL DEFAULT 'first'", "");
            conn.execute_batch(&old_schema).unwrap();
            conn.execute_batch(
                "INSERT INTO entrants VALUES (1, 'Asha', 'Birds', 100, 0),
                                             (2, 'Ira', 'Frogs', 101, 0);
                 INSERT INTO tokens VALUES ('a-verifiable-link');
                 INSERT INTO pairs (santa, santa_name, giftee, token, made_at, assignment)
                 VALUES (1, 'Asha', 2, 'a-verifiable-link', 200, 'sent');",
            )
            .unwrap();
        }
        let store = Store::open_at(&runtime).unwrap();
        let pair = store.pair_for_token("a-verifiable-link").unwrap().unwrap();
        assert_eq!(pair.batch, "first");
        assert_eq!((pair.santa, pair.giftee), (1, 2));
        assert!(pair.dm_sent);
        assert!(store.waiting().unwrap().is_empty());
    }

    #[test]
    fn adding_gifs_preserves_old_gifts_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join(".runtime");
        let images = runtime.join("santa");
        std::fs::create_dir_all(&images).unwrap();
        {
            let conn = Connection::open(runtime.join("santa.db")).unwrap();
            let old_schema = SCHEMA.replace(",\n        gif TEXT", "");
            assert!(!old_schema.contains("gif TEXT"));
            conn.execute_batch(&old_schema).unwrap();
            conn.execute_batch(
                "INSERT INTO entrants VALUES (1, 'Asha', 'Birds', 100, 0),
                                             (2, 'Ira', 'Frogs', 101, 0);
                 INSERT INTO tokens VALUES ('first-token'), ('second-token');
                 INSERT INTO pairs (id, santa, santa_name, giftee, token, made_at)
                 VALUES (1, 1, 'Asha', 2, 'first-token', 200), (2, 2, 'Ira', 1, 'second-token', 200);
                 INSERT INTO gifts (pair_id, png_path, note, show_ok, updated_at)
                 VALUES (1, '1.png', 'Happy Christmas!', 1, 300);
                 INSERT INTO pending_gifts (pair_id, note, show_ok, updated_at)
                 VALUES (2, 'Happy holidays!', 0, 350);",
            )
            .unwrap();
            std::fs::write(images.join("1.png"), b"saved picture").unwrap();
            std::fs::write(images.join("2.pending"), b"pending picture").unwrap();
        }
        for _ in 0..2 {
            let store = Store::open_at(&runtime).unwrap();
            let gift = store.gift(1).unwrap().unwrap();
            assert_eq!(
                (gift.note.as_str(), gift.show_ok, gift.updated_at, &gift.gif),
                ("Happy Christmas!", true, 300, &None),
            );
            assert_eq!(store.read_gift(&gift).unwrap(), b"saved picture");
            let gift = store.gift(2).unwrap().unwrap();
            assert_eq!(
                (gift.note.as_str(), gift.show_ok, gift.updated_at, &gift.gif),
                ("Happy holidays!", false, 350, &None),
            );
            assert_eq!(store.read_gift(&gift).unwrap(), b"pending picture");
        }
    }

    #[test]
    fn restart_keeps_gift_and_gif_delivery_checkpoints() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path();
        {
            let store = Store::open_at(runtime).unwrap();
            assert!(store.claim("reveal:1", 300).unwrap());
            assert!(store.claim_gift_delivery("reveal:2").unwrap());
            assert!(store.claim_gift_delivery("gallery:2").unwrap());
            store
                .set_gift_delivery("reveal:2", GiftDelivery::GifPending)
                .unwrap();
            store
                .set_gift_delivery("gallery:2", GiftDelivery::SendingGif)
                .unwrap();
            assert!(store.claim_gift_delivery("reveal:3").unwrap());
        }
        let store = Store::open_at(runtime).unwrap();
        for (key, expected) in [
            ("reveal:1", GiftDelivery::Done),
            ("reveal:2", GiftDelivery::GifPending),
            ("gallery:2", GiftDelivery::SendingGif),
            ("reveal:3", GiftDelivery::SendingGift),
        ] {
            assert_eq!(store.gift_delivery(key).unwrap(), Some(expected));
            assert!(!store.claim_gift_delivery(key).unwrap());
        }
        assert_eq!(store.gift_delivery("gallery:3").unwrap(), None);
    }

    #[test]
    fn restart_keeps_claims_and_finishes_interrupted_gift_writes() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join(".runtime");
        let gif = "https://i.giphy.com/christmas.gif";
        let first;
        let second;
        {
            let store = Store::open_at(&runtime).unwrap();
            sign_up(&store);
            let pairs = first_pairs(&store, 200);
            first = pairs[0].id;
            second = pairs[1].id;
            assert!(store.claim("nudge:1", 300).unwrap());
            assert!(store.claim(REVEAL_STARTED, 400).unwrap());
            assert!(!store.claim("nudge:1", 350).unwrap());
            assert!(store.claim_assignment(&pairs[0], 250).unwrap());

            std::fs::create_dir_all(&store.images).unwrap();
            for (id, suffix) in [(first, "pending"), (second, "png")] {
                std::fs::write(store.images.join(format!("{id}.{suffix}")), [id as u8]).unwrap();
                store
                    .conn
                    .execute(
                        "INSERT INTO pending_gifts (pair_id, note, show_ok, updated_at, gif)
                         VALUES (?1, 'Hi!', 1, 350, ?2)",
                        params![id, gif],
                    )
                    .unwrap();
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
            assert_eq!(gift.gif.as_deref(), Some(gif));
            assert_eq!(store.read_gift(&gift).unwrap(), [id as u8]);
        }
        assert!(!store.images.join(format!("{first}.pending")).exists());
    }
}
