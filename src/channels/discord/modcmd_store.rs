//! Numbered moderation cases and saved channel overwrites in `modcases.db`.
//! A new ban or timeout replaces the previous active one for that member in
//! the same transaction that records the case.

use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

pub(super) const DEFAULT_CASE_START: i64 = 139;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS cases (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        guild_id INTEGER NOT NULL,
        kind TEXT NOT NULL,
        target_id INTEGER NOT NULL,
        target_name TEXT NOT NULL,
        moderator_id INTEGER NOT NULL,
        moderator_name TEXT NOT NULL,
        reason TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        duration_secs INTEGER,
        expires_at INTEGER,
        active INTEGER NOT NULL DEFAULT 0,
        deleted INTEGER NOT NULL DEFAULT 0,
        dm_delivered INTEGER,
        log_message_id INTEGER,
        log_channel_id INTEGER,
        related_case_id INTEGER REFERENCES cases(id),
        ban_audit_reason TEXT,
        target_profile TEXT
    );
    CREATE INDEX IF NOT EXISTS cases_by_member ON cases (guild_id, target_id, id DESC);
    CREATE INDEX IF NOT EXISTS cases_by_moderator ON cases (guild_id, moderator_id, id DESC);
    CREATE INDEX IF NOT EXISTS cases_by_date ON cases (guild_id, created_at);
    CREATE UNIQUE INDEX IF NOT EXISTS current_sanctions
        ON cases (guild_id, target_id, kind) WHERE active = 1 AND kind IN ('ban', 'timeout');
    CREATE INDEX IF NOT EXISTS case_expiries ON cases (expires_at) WHERE active = 1;
    CREATE TABLE IF NOT EXISTS pending_bans (
        guild_id INTEGER NOT NULL,
        target_id INTEGER NOT NULL,
        body TEXT NOT NULL,
        confirmed INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (guild_id, target_id)
    );
    CREATE TABLE IF NOT EXISTS channel_locks (
        guild_id INTEGER NOT NULL,
        channel_id INTEGER NOT NULL,
        allow_bits INTEGER,
        deny_bits INTEGER,
        PRIMARY KEY (guild_id, channel_id),
        CHECK ((allow_bits IS NULL) = (deny_bits IS NULL))
    );
";

static DB: OnceLock<Mutex<Store>> = OnceLock::new();

/// The shared store. Release this lock before calling Discord.
pub fn db() -> Option<&'static Mutex<Store>> {
    DB.get()
}

/// Opens `<workspace>/.runtime/modcases.db` on startup.
pub fn open(workspace: &str) -> anyhow::Result<()> {
    if DB.get().is_none() {
        let runtime = crate::utils::build_path(workspace, &[".runtime"]);
        std::fs::create_dir_all(&runtime)?;
        let _ = DB.set(Mutex::new(Store::open_at(&runtime.join("modcases.db"))?));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Warn,
    Unwarn,
    Timeout,
    Untimeout,
    Kick,
    Ban,
    Unban,
    ExpiredUnban,
    Softban,
    Note,
    Reason,
}

impl Kind {
    pub const ALL: &'static [Self] = &[
        Self::Warn,
        Self::Unwarn,
        Self::Timeout,
        Self::Untimeout,
        Self::Kick,
        Self::Ban,
        Self::Unban,
        Self::ExpiredUnban,
        Self::Softban,
        Self::Note,
        Self::Reason,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Unwarn => "unwarn",
            Self::Timeout => "timeout",
            Self::Untimeout => "untimeout",
            Self::Kick => "kick",
            Self::Ban => "ban",
            Self::Unban => "unban",
            Self::ExpiredUnban => "expired_unban",
            Self::Softban => "softban",
            Self::Note => "note",
            Self::Reason => "reason",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Warn => "Warn",
            Self::Unwarn => "Unwarn",
            Self::Timeout => "Timeout",
            Self::Untimeout => "Untimeout",
            Self::Kick => "Kick",
            Self::Ban => "Ban",
            Self::Unban => "Unban",
            Self::ExpiredUnban => "Unban (expired)",
            Self::Softban => "Softban",
            Self::Note => "Note",
            Self::Reason => "Reason edited",
        }
    }

    fn replaces(self) -> Option<Self> {
        match self {
            Self::Ban | Self::Unban | Self::ExpiredUnban | Self::Softban => Some(Self::Ban),
            Self::Timeout | Self::Untimeout => Some(Self::Timeout),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Case {
    pub id: i64,
    pub guild_id: u64,
    pub kind: Kind,
    pub target_id: u64,
    pub target_name: String,
    pub moderator_id: u64,
    pub moderator_name: String,
    pub reason: String,
    pub created_at: i64,
    pub duration_secs: Option<i64>,
    pub expires_at: Option<i64>,
    /// Whether this is the current ban or timeout. A timeout can have elapsed
    /// on Discord until another case replaces it here.
    pub active: bool,
    pub deleted: bool,
    /// None if no DM was attempted.
    pub dm_delivered: Option<bool>,
    pub log_message_id: Option<u64>,
    pub log_channel_id: Option<u64>,
    pub related_case_id: Option<i64>,
    /// The Discord reason at the time of the ban, kept across later edits.
    #[serde(skip)]
    pub ban_audit_reason: Option<String>,
    #[serde(skip)]
    pub target_profile: Option<TargetProfile>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct TargetProfile {
    pub username: String,
    pub avatar: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct NewCase {
    pub guild_id: u64,
    pub kind: Kind,
    pub target_id: u64,
    pub target_name: String,
    pub moderator_id: u64,
    pub moderator_name: String,
    pub reason: String,
    pub created_at: i64,
    pub duration_secs: Option<i64>,
    pub dm_delivered: Option<bool>,
    pub related_case_id: Option<i64>,
    pub ban_audit_reason: Option<String>,
    #[serde(default)]
    pub target_profile: Option<TargetProfile>,
}

#[derive(Default)]
pub struct Filter {
    pub guild_id: u64,
    pub target_id: Option<u64>,
    pub moderator_id: Option<u64>,
    pub kind: Option<Kind>,
    pub active_warnings: bool,
    pub active_timed_at: Option<i64>,
}

#[derive(Serialize)]
pub struct Summary {
    pub active_temp_bans: i64,
    pub active_timeouts: i64,
    pub warnings_this_month: i64,
    pub moderators: Vec<ModeratorCount>,
}

#[derive(Serialize)]
pub struct ModeratorCount {
    pub moderator_id: u64,
    pub moderator_name: String,
    pub count: i64,
}

pub struct Store {
    conn: Connection,
}

type LockSnapshot = Option<(u64, u64)>;

const COLUMNS: &str = "id, guild_id, kind, target_id, target_name, moderator_id, moderator_name,
    reason, created_at, duration_secs, expires_at, active, deleted, dm_delivered,
    log_message_id, log_channel_id, related_case_id, ban_audit_reason, target_profile";

fn read_case(row: &rusqlite::Row<'_>) -> rusqlite::Result<Case> {
    let kind: String = row.get(2)?;
    Ok(Case {
        id: row.get(0)?,
        guild_id: row.get::<_, i64>(1)? as u64,
        kind: Kind::from_key(&kind).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                format!("unknown moderation case kind: {kind}").into(),
            )
        })?,
        target_id: row.get::<_, i64>(3)? as u64,
        target_name: row.get(4)?,
        moderator_id: row.get::<_, i64>(5)? as u64,
        moderator_name: row.get(6)?,
        reason: row.get(7)?,
        created_at: row.get(8)?,
        duration_secs: row.get(9)?,
        expires_at: row.get(10)?,
        active: row.get(11)?,
        deleted: row.get(12)?,
        dm_delivered: row.get(13)?,
        log_message_id: row.get::<_, Option<i64>>(14)?.map(|id| id as u64),
        log_channel_id: row.get::<_, Option<i64>>(15)?.map(|id| id as u64),
        related_case_id: row.get(16)?,
        ban_audit_reason: row.get(17)?,
        target_profile: row
            .get::<_, Option<String>>(18)?
            .map(|body| {
                serde_json::from_str(&body).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        18,
                        rusqlite::types::Type::Text,
                        error.into(),
                    )
                })
            })
            .transpose()?,
    })
}

fn read_pending_ban(row: &rusqlite::Row<'_>) -> rusqlite::Result<(NewCase, bool)> {
    let body: String = row.get(0)?;
    let draft = serde_json::from_str(&body).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, error.into())
    })?;
    Ok((draft, row.get(1)?))
}

fn delete_pending_ban(conn: &Connection, guild: u64, target: u64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM pending_bans WHERE guild_id = ?1 AND target_id = ?2",
        params![guild as i64, target as i64],
    )
}

fn expires_at(start: i64, duration: i64) -> rusqlite::Result<i64> {
    start
        .checked_add(duration)
        .filter(|_| duration > 0)
        .ok_or(rusqlite::Error::InvalidQuery)
}

fn insert_case(
    conn: &Connection,
    draft: &NewCase,
    related: Option<i64>,
    case_start: i64,
) -> rusqlite::Result<Case> {
    if let Some(kind) = draft.kind.replaces() {
        conn.execute(
            "UPDATE cases SET active = 0
             WHERE guild_id = ?1 AND target_id = ?2 AND kind = ?3 AND active = 1",
            params![draft.guild_id as i64, draft.target_id as i64, kind.key()],
        )?;
    }
    let expiry = draft
        .duration_secs
        .map(|duration| expires_at(draft.created_at, duration))
        .transpose()?;
    let active = matches!(draft.kind, Kind::Ban | Kind::Timeout);
    let target_profile = draft
        .target_profile
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
    // Supplying a higher id raises SQLite's AUTOINCREMENT sequence. Otherwise
    // let SQLite allocate the next id, including after a reopen or deletion.
    conn.query_row(
        &format!(
            "INSERT INTO cases
                (id, guild_id, kind, target_id, target_name, moderator_id, moderator_name, reason,
                 created_at, duration_secs, expires_at, active, dm_delivered,
                 related_case_id, ban_audit_reason, target_profile)
             VALUES (CASE WHEN COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'cases'), 0)
                               < ?16 THEN ?16 END,
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             RETURNING {COLUMNS}"
        ),
        params![
            draft.guild_id as i64,
            draft.kind.key(),
            draft.target_id as i64,
            draft.target_name,
            draft.moderator_id as i64,
            draft.moderator_name,
            draft.reason,
            draft.created_at,
            draft.duration_secs,
            expiry,
            active,
            draft.dm_delivered,
            related.or(draft.related_case_id),
            draft.ban_audit_reason,
            target_profile,
            case_start,
        ],
        read_case,
    )
}

fn load_case(conn: &Connection, id: i64) -> rusqlite::Result<Option<Case>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM cases WHERE id = ?1"),
        [id],
        read_case,
    )
    .optional()
}

fn update_reason(conn: &Connection, id: i64, reason: &str) -> rusqlite::Result<Option<Case>> {
    conn.query_row(
        &format!("UPDATE cases SET reason = ?2 WHERE id = ?1 RETURNING {COLUMNS}"),
        params![id, reason],
        read_case,
    )
    .optional()
}

fn action_matches(original: &Case, draft: &NewCase, kind: Kind) -> bool {
    draft.kind == kind
        && draft.guild_id == original.guild_id
        && draft.target_id == original.target_id
}

impl Store {
    fn open_at(path: &Path) -> rusqlite::Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> rusqlite::Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut conn: Connection) -> rusqlite::Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;",
        )?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA)?;
        let has_target_profile = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('cases') WHERE name = 'target_profile')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !has_target_profile {
            tx.execute("ALTER TABLE cases ADD COLUMN target_profile TEXT", [])?;
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    pub fn record(&mut self, draft: &NewCase, case_start: i64) -> rusqlite::Result<Case> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let case = insert_case(&tx, draft, None, case_start)?;
        tx.commit()?;
        Ok(case)
    }

    /// Saves an intent before sending the ban request so the timer can recover
    /// if Discord applies it before the bot can record the case.
    pub fn stage_ban(&self, draft: &NewCase) -> rusqlite::Result<()> {
        if !matches!(draft.kind, Kind::Ban | Kind::Softban) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let body = serde_json::to_string(draft)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
        self.conn.execute(
            "INSERT INTO pending_bans (guild_id, target_id, body) VALUES (?1, ?2, ?3)",
            params![draft.guild_id as i64, draft.target_id as i64, body],
        )?;
        Ok(())
    }

    pub fn mark_ban_applied(&self, guild: u64, target: u64) -> rusqlite::Result<()> {
        let updated = self.conn.execute(
            "UPDATE pending_bans SET confirmed = 1 WHERE guild_id = ?1 AND target_id = ?2",
            params![guild as i64, target as i64],
        )?;
        if updated != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub fn pending_bans(&self) -> rusqlite::Result<Vec<(NewCase, bool)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT body, confirmed FROM pending_bans ORDER BY guild_id, target_id",
        )?;
        stmt.query_map([], read_pending_ban)?.collect()
    }

    pub fn pending_ban(
        &self,
        guild: u64,
        target: u64,
    ) -> rusqlite::Result<Option<(NewCase, bool)>> {
        self.conn
            .query_row(
                "SELECT body, confirmed FROM pending_bans WHERE guild_id = ?1 AND target_id = ?2",
                params![guild as i64, target as i64],
                read_pending_ban,
            )
            .optional()
    }

    pub fn clear_pending_ban(&self, guild: u64, target: u64) -> rusqlite::Result<()> {
        delete_pending_ban(&self.conn, guild, target)?;
        Ok(())
    }

    pub fn record_pending_ban(
        &mut self,
        draft: &NewCase,
        case_start: i64,
    ) -> rusqlite::Result<Case> {
        if !matches!(draft.kind, Kind::Ban | Kind::Softban) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if delete_pending_ban(&tx, draft.guild_id, draft.target_id)? != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let case = insert_case(&tx, draft, None, case_start)?;
        tx.commit()?;
        Ok(case)
    }

    pub fn get(&self, id: i64) -> rusqlite::Result<Option<Case>> {
        load_case(&self.conn, id)
    }

    pub fn list(
        &self,
        filter: &Filter,
        limit: u32,
        offset: u32,
    ) -> rusqlite::Result<(Vec<Case>, i64)> {
        const FILTERS: &str = "guild_id = ?1 AND (?2 IS NULL OR target_id = ?2)
            AND (?3 IS NULL OR moderator_id = ?3) AND (?4 IS NULL OR kind = ?4)
            AND (NOT ?5 OR (kind = 'warn' AND deleted = 0))
            AND (?6 IS NULL OR (active = 1 AND expires_at IS NOT NULL
                AND (kind = 'ban' OR (kind = 'timeout' AND expires_at > ?6))))";
        let guild = filter.guild_id as i64;
        let target = filter.target_id.map(|id| id as i64);
        let moderator = filter.moderator_id.map(|id| id as i64);
        let kind = filter.kind.map(Kind::key);
        let total = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM cases WHERE {FILTERS}"),
            params![
                guild,
                target,
                moderator,
                kind,
                filter.active_warnings,
                filter.active_timed_at
            ],
            |row| row.get(0),
        )?;
        let order = if filter.active_timed_at.is_some() {
            "expires_at, id"
        } else {
            "id DESC"
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM cases WHERE {FILTERS} ORDER BY {order} LIMIT ?7 OFFSET ?8"
        ))?;
        let cases = stmt
            .query_map(
                params![
                    guild,
                    target,
                    moderator,
                    kind,
                    filter.active_warnings,
                    filter.active_timed_at,
                    limit,
                    offset
                ],
                read_case,
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok((cases, total))
    }

    pub fn set_log(&self, id: i64, channel: u64, message: u64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE cases SET log_channel_id = ?2, log_message_id = ?3 WHERE id = ?1",
            params![id, channel as i64, message as i64],
        )?;
        Ok(())
    }

    pub fn edit_reason(&self, id: i64, reason: &str) -> rusqlite::Result<Option<Case>> {
        update_reason(&self.conn, id, reason)
    }

    pub fn edit_reason_record(
        &mut self,
        id: i64,
        reason: &str,
        draft: &NewCase,
        case_start: i64,
    ) -> rusqlite::Result<Option<(Case, Case)>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(original) = update_reason(&tx, id, reason)? else {
            return Ok(None);
        };
        if !action_matches(&original, draft, Kind::Reason) {
            return Ok(None);
        }
        let action = insert_case(&tx, draft, Some(id), case_start)?;
        tx.commit()?;
        Ok(Some((original, action)))
    }

    pub fn unwarn(
        &mut self,
        id: i64,
        draft: &NewCase,
        case_start: i64,
    ) -> rusqlite::Result<Option<Case>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let original = tx
            .query_row(
                &format!(
                    "UPDATE cases SET deleted = 1 WHERE id = ?1 AND kind = 'warn' AND deleted = 0
                     RETURNING {COLUMNS}"
                ),
                [id],
                read_case,
            )
            .optional()?;
        let Some(original) = original.filter(|case| action_matches(case, draft, Kind::Unwarn))
        else {
            return Ok(None);
        };
        let action = insert_case(&tx, draft, Some(original.id), case_start)?;
        tx.commit()?;
        Ok(Some(action))
    }

    pub fn change_duration(
        &self,
        id: i64,
        duration_secs: i64,
        now: i64,
    ) -> rusqlite::Result<Option<Case>> {
        let Some(original) = self.get(id)? else {
            return Ok(None);
        };
        let expiry = expires_at(original.created_at, duration_secs)?;
        self.conn
            .query_row(
                &format!(
                    "UPDATE cases SET duration_secs = ?2, expires_at = ?3
                     WHERE id = ?1 AND active = 1 AND
                        ((kind = 'ban' AND expires_at IS NOT NULL)
                        OR (kind = 'timeout' AND expires_at > ?4))
                     RETURNING {COLUMNS}"
                ),
                params![id, duration_secs, expiry, now],
                read_case,
            )
            .optional()
    }

    pub fn deactivate(&self, id: i64) -> rusqlite::Result<bool> {
        self.conn
            .execute(
                "UPDATE cases SET active = 0 WHERE id = ?1 AND active = 1",
                [id],
            )
            .map(|updated| updated == 1)
    }

    pub fn active_warn_count(
        &self,
        guild: u64,
        target: u64,
        since: i64,
        now: i64,
    ) -> rusqlite::Result<i64> {
        self.conn.query_row(
            "SELECT COUNT(*) FROM cases
             WHERE guild_id = ?1 AND target_id = ?2 AND kind = 'warn' AND deleted = 0
                AND created_at BETWEEN ?3 AND ?4",
            params![guild as i64, target as i64, since, now],
            |row| row.get(0),
        )
    }

    pub fn active_case(
        &self,
        guild: u64,
        target: u64,
        kind: Kind,
    ) -> rusqlite::Result<Option<Case>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM cases
                     WHERE guild_id = ?1 AND target_id = ?2 AND kind = ?3 AND active = 1"
                ),
                params![guild as i64, target as i64, kind.key()],
                read_case,
            )
            .optional()
    }

    pub fn expired_bans(&self, now: i64) -> rusqlite::Result<Vec<Case>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM cases WHERE active = 1 AND kind = 'ban' AND expires_at <= ?1
             ORDER BY expires_at, id"
        ))?;
        stmt.query_map([now], read_case)?.collect()
    }

    /// Completes an unban only while the same temporary ban still needs expiry.
    /// A caller must serialize this check and the Discord action against other
    /// ban changes.
    pub fn expire_ban(
        &mut self,
        id: i64,
        now: i64,
        draft: &NewCase,
        case_start: i64,
    ) -> rusqlite::Result<Option<Case>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(original) = load_case(&tx, id)? else {
            return Ok(None);
        };
        if original.kind != Kind::Ban
            || !original.active
            || original.expires_at.is_none_or(|expiry| expiry > now)
            || !action_matches(&original, draft, Kind::ExpiredUnban)
        {
            return Ok(None);
        }
        let action = insert_case(&tx, draft, Some(id), case_start)?;
        tx.commit()?;
        Ok(Some(action))
    }

    pub fn summary(
        &self,
        guild_id: u64,
        now: i64,
        month_start: i64,
        moderator_since: i64,
    ) -> rusqlite::Result<Summary> {
        let (active_temp_bans, active_timeouts, warnings_this_month) = self.conn.query_row(
            "SELECT
                COUNT(*) FILTER (WHERE kind = 'ban' AND active = 1 AND expires_at IS NOT NULL),
                COUNT(*) FILTER (WHERE kind = 'timeout' AND active = 1 AND expires_at > ?2),
                COUNT(*) FILTER (WHERE kind = 'warn' AND deleted = 0 AND created_at BETWEEN ?3 AND ?2)
             FROM cases WHERE guild_id = ?1",
            params![guild_id as i64, now, month_start],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let mut stmt = self.conn.prepare_cached(
            "WITH counts AS (
                SELECT COUNT(*) AS n, MAX(id) AS last_case
                FROM cases WHERE guild_id = ?1 AND created_at BETWEEN ?2 AND ?3
                GROUP BY moderator_id
            )
            SELECT moderator_id, moderator_name, counts.n
            FROM counts JOIN cases ON cases.id = counts.last_case
            ORDER BY counts.n DESC, moderator_name COLLATE NOCASE, moderator_id",
        )?;
        let moderators = stmt
            .query_map(params![guild_id as i64, moderator_since, now], |row| {
                Ok(ModeratorCount {
                    moderator_id: row.get::<_, i64>(0)? as u64,
                    moderator_name: row.get(1)?,
                    count: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Summary {
            active_temp_bans,
            active_timeouts,
            warnings_this_month,
            moderators,
        })
    }

    /// A saved channel can have had no @everyone overwrite before locking.
    pub fn lock_snapshot(
        &self,
        guild_id: u64,
        channel_id: u64,
    ) -> rusqlite::Result<Option<LockSnapshot>> {
        self.conn
            .query_row(
                "SELECT allow_bits, deny_bits FROM channel_locks WHERE guild_id = ?1 AND channel_id = ?2",
                params![guild_id as i64, channel_id as i64],
                |row| {
                    let allow: Option<i64> = row.get(0)?;
                    let deny: Option<i64> = row.get(1)?;
                    Ok(allow.zip(deny).map(|(allow, deny)| (allow as u64, deny as u64)))
                },
            )
            .optional()
    }

    pub fn save_lock_snapshot(
        &self,
        guild_id: u64,
        channel_id: u64,
        snapshot: LockSnapshot,
    ) -> rusqlite::Result<()> {
        let (allow, deny) = snapshot
            .map(|(allow, deny)| (Some(allow as i64), Some(deny as i64)))
            .unwrap_or_default();
        self.conn.execute(
            "INSERT INTO channel_locks (guild_id, channel_id, allow_bits, deny_bits)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(guild_id, channel_id) DO NOTHING",
            params![guild_id as i64, channel_id as i64, allow, deny],
        )?;
        Ok(())
    }

    pub fn remove_lock_snapshot(&self, guild_id: u64, channel_id: u64) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM channel_locks WHERE guild_id = ?1 AND channel_id = ?2",
            params![guild_id as i64, channel_id as i64],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(kind: Kind, target_id: u64, created_at: i64) -> NewCase {
        NewCase {
            guild_id: 1,
            kind,
            target_id,
            target_name: format!("Member {target_id}"),
            moderator_id: 2,
            moderator_name: "Mod".into(),
            reason: "Original reason".into(),
            created_at,
            duration_secs: None,
            dm_delivered: None,
            related_case_id: None,
            ban_audit_reason: None,
            target_profile: None,
        }
    }

    #[test]
    fn case_numbers_and_log_references_survive_reason_edits() {
        let mut store = Store::in_memory().unwrap();
        let mut ban = draft(Kind::Ban, 3, 100);
        ban.duration_secs = Some(20);
        ban.ban_audit_reason = Some("Mod: Original reason".into());
        ban.dm_delivered = Some(false);
        let ban = store.record(&ban, 1).unwrap();
        let warn = store.record(&draft(Kind::Warn, 4, 110), 1).unwrap();
        assert_eq!((ban.id, warn.id), (1, 2));
        store.set_log(ban.id, u64::MAX, 901).unwrap();

        let updated = store.edit_reason(ban.id, "New reason").unwrap().unwrap();
        assert_eq!(updated.id, ban.id);
        assert_eq!(updated.reason, "New reason");
        assert_eq!(updated.log_channel_id, Some(u64::MAX));
        assert_eq!(updated.log_message_id, Some(901));
        assert_eq!(updated.dm_delivered, Some(false));
        assert_eq!(
            updated.ban_audit_reason.as_deref(),
            Some("Mod: Original reason")
        );
        assert!(store.edit_reason(99, "Missing").unwrap().is_none());

        let mut edit = draft(Kind::Reason, 3, 120);
        edit.moderator_name = "panel: Admin".into();
        let (updated, action) = store
            .edit_reason_record(ban.id, "Panel reason", &edit, 1)
            .unwrap()
            .unwrap();
        assert_eq!(updated.reason, "Panel reason");
        assert_eq!(action.id, 3);
        assert_eq!(action.related_case_id, Some(ban.id));
        assert_eq!(action.moderator_name, "panel: Admin");
    }

    #[test]
    fn case_numbers_start_at_the_floor_and_never_go_backwards() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("modcases.db");
        let mut warning = draft(Kind::Warn, 3, 100);
        warning.target_profile = Some(TargetProfile {
            username: "prime_kiwi_78276".into(),
            avatar: "https://cdn.discordapp.com/embed/avatars/0.png".into(),
        });
        {
            let mut store = Store::open_at(&path).unwrap();
            assert_eq!(store.record(&warning, DEFAULT_CASE_START).unwrap().id, 139);
            assert_eq!(store.record(&warning, 130).unwrap().id, 140);
        }
        let mut store = Store::open_at(&path).unwrap();
        let original = store.get(139).unwrap().unwrap();
        assert_eq!(original.target_profile, warning.target_profile);
        assert_eq!(store.record(&warning, DEFAULT_CASE_START).unwrap().id, 141);
        assert_eq!(store.record(&warning, 200).unwrap().id, 200);
    }

    #[test]
    fn only_current_warnings_in_the_window_count_toward_escalation() {
        let mut store = Store::in_memory().unwrap();
        let target = 3;
        let since = 100;
        let threshold = 3;
        store
            .record(&draft(Kind::Warn, target, since - 1), 1)
            .unwrap();

        let removed = store.record(&draft(Kind::Warn, target, 105), 1).unwrap();
        let unwarn = draft(Kind::Unwarn, target, 109);
        let action = store.unwarn(removed.id, &unwarn, 1).unwrap().unwrap();
        assert_eq!(action.kind, Kind::Unwarn);
        assert_eq!(action.related_case_id, Some(removed.id));
        assert!(store.get(removed.id).unwrap().unwrap().deleted);
        assert!(store.unwarn(removed.id, &unwarn, 1).unwrap().is_none());
        assert_eq!(store.active_warn_count(1, target, since, 109).unwrap(), 0);

        for (ts, count) in [(110, 1), (111, 2), (112, 3), (113, 4)] {
            store.record(&draft(Kind::Warn, target, ts), 1).unwrap();
            let active = store.active_warn_count(1, target, since, ts).unwrap();
            assert_eq!(active, count);
            assert_eq!(active == threshold, ts == 112);
        }

        let filter = Filter {
            guild_id: 1,
            target_id: Some(target),
            active_warnings: true,
            ..Filter::default()
        };
        let (warnings, total) = store.list(&filter, 50, 0).unwrap();
        assert_eq!(total, 5);
        assert!(
            warnings
                .iter()
                .all(|case| case.kind == Kind::Warn && !case.deleted)
        );
        assert_eq!(store.active_warn_count(1, target, since, 111).unwrap(), 2);
    }

    #[test]
    fn expiry_picks_only_current_due_bans_and_remembers_completion_after_restart() {
        let runtime = tempfile::tempdir().unwrap();
        let path = runtime.path().join("modcases.db");
        let temp_ban = |target_id, created_at, duration| {
            let mut draft = draft(Kind::Ban, target_id, created_at);
            draft.duration_secs = Some(duration);
            draft
        };
        let (due, superseded, future);
        {
            let mut store = Store::open_at(&path).unwrap();
            due = store.record(&temp_ban(3, 100, 30), 1).unwrap();
            superseded = store.record(&temp_ban(4, 100, 30), 1).unwrap();
            future = store.record(&temp_ban(5, 120, 60), 1).unwrap();
            let permanent = store.record(&draft(Kind::Ban, 4, 125), 1).unwrap();
            let active = store.active_case(1, 4, Kind::Ban).unwrap().unwrap();
            assert_eq!(active.id, permanent.id);
            assert!(active.expires_at.is_none());

            let mut timeout = draft(Kind::Timeout, 6, 100);
            timeout.duration_secs = Some(10);
            store.record(&timeout, 1).unwrap();
        }
        {
            let mut store = Store::open_at(&path).unwrap();
            assert!(store.expired_bans(129).unwrap().is_empty());
            assert_eq!(store.expired_bans(130).unwrap(), vec![due.clone()]);
            assert_eq!(
                store
                    .list(
                        &Filter {
                            guild_id: 1,
                            active_timed_at: Some(130),
                            ..Filter::default()
                        },
                        5,
                        0
                    )
                    .unwrap(),
                (vec![due.clone(), future.clone()], 2)
            );
            assert!(
                store
                    .expire_ban(superseded.id, 130, &draft(Kind::ExpiredUnban, 4, 130), 1)
                    .unwrap()
                    .is_none()
            );
            let action = store
                .expire_ban(due.id, 130, &draft(Kind::ExpiredUnban, 3, 130), 1)
                .unwrap()
                .unwrap();
            assert_eq!(action.id, 6);
            assert_eq!(action.kind, Kind::ExpiredUnban);
            assert_eq!(action.related_case_id, Some(due.id));
            assert!(!store.get(due.id).unwrap().unwrap().active);
        }
        let mut store = Store::open_at(&path).unwrap();
        assert!(store.expired_bans(130).unwrap().is_empty());
        assert!(
            store
                .expire_ban(due.id, 130, &draft(Kind::ExpiredUnban, 3, 130), 1)
                .unwrap()
                .is_none()
        );
        assert_eq!(store.expired_bans(180).unwrap(), vec![future]);
    }

    #[test]
    fn duration_is_measured_from_the_original_start_and_updates_expiry_selection() {
        let mut store = Store::in_memory().unwrap();
        let mut temp_ban = draft(Kind::Ban, 3, 100);
        temp_ban.duration_secs = Some(60);
        let ban = store.record(&temp_ban, 1).unwrap();
        let changed = store.change_duration(ban.id, 100, 150).unwrap().unwrap();
        assert_eq!(changed.created_at, 100);
        assert_eq!(changed.duration_secs, Some(100));
        assert_eq!(changed.expires_at, Some(200));
        assert!(store.expired_bans(160).unwrap().is_empty());
        assert_eq!(store.expired_bans(200).unwrap(), vec![changed]);

        let lift = store.record(&draft(Kind::Unban, 3, 161), 1).unwrap();
        assert!(store.change_duration(lift.id, 100, 162).unwrap().is_none());
        assert!(store.change_duration(ban.id, 100, 162).unwrap().is_none());
    }

    #[test]
    fn pending_bans_survive_restart_and_record_only_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("modcases.db");
        let mut softban = draft(Kind::Softban, 3, 100);
        softban.ban_audit_reason = Some("Mod: Original reason".into());
        softban.dm_delivered = Some(true);
        {
            let store = Store::open_at(&path).unwrap();
            store.stage_ban(&softban).unwrap();
            assert!(store.stage_ban(&draft(Kind::Ban, 3, 101)).is_err());
            assert!(store.stage_ban(&draft(Kind::Warn, 4, 101)).is_err());
        }
        {
            let store = Store::open_at(&path).unwrap();
            assert_eq!(
                store.pending_bans().unwrap(),
                vec![(softban.clone(), false)]
            );
            store.mark_ban_applied(1, 3).unwrap();
        }
        let mut store = Store::open_at(&path).unwrap();
        assert_eq!(
            store.pending_ban(1, 3).unwrap(),
            Some((softban.clone(), true))
        );
        let recovered = store.record_pending_ban(&softban, 1).unwrap();
        assert_eq!(recovered.kind, Kind::Softban);
        assert_eq!(recovered.dm_delivered, Some(true));
        assert!(store.pending_bans().unwrap().is_empty());
        assert!(store.record_pending_ban(&softban, 1).is_err());
        let filter = Filter {
            guild_id: 1,
            ..Filter::default()
        };
        assert_eq!(store.list(&filter, 10, 0).unwrap().1, 1);
    }

    #[test]
    fn failed_pending_ban_case_leaves_the_intent_and_previous_ban_in_place() {
        let mut store = Store::in_memory().unwrap();
        let mut temporary = draft(Kind::Ban, 3, 100);
        temporary.duration_secs = Some(30);
        let original = store.record(&temporary, 1).unwrap();

        let permanent = draft(Kind::Ban, 3, 120);
        store.stage_ban(&permanent).unwrap();
        let mut invalid = permanent.clone();
        invalid.duration_secs = Some(i64::MAX);
        assert!(store.record_pending_ban(&invalid, 1).is_err());
        assert_eq!(store.pending_ban(1, 3).unwrap(), Some((permanent, false)));
        assert_eq!(store.active_case(1, 3, Kind::Ban).unwrap(), Some(original));

        store.clear_pending_ban(1, 3).unwrap();
        store.clear_pending_ban(1, 3).unwrap();
        assert!(store.pending_ban(1, 3).unwrap().is_none());
    }

    #[test]
    fn saved_overwrite_keeps_exact_bits_and_distinguishes_no_prior_overwrite() {
        let mut store = Store::in_memory().unwrap();
        let bits = Some((u64::MAX - 1, 1));
        assert_eq!(store.lock_snapshot(1, 4).unwrap(), None);
        store.save_lock_snapshot(1, 4, None).unwrap();
        store.save_lock_snapshot(1, 4, bits).unwrap();
        assert_eq!(store.lock_snapshot(1, 4).unwrap(), Some(None));
        store.save_lock_snapshot(2, 4, bits).unwrap();
        assert_eq!(store.lock_snapshot(2, 4).unwrap(), Some(bits));
        store.remove_lock_snapshot(1, 4).unwrap();
        assert_eq!(store.lock_snapshot(1, 4).unwrap(), None);

        let mut ban = draft(Kind::Ban, 3, 100);
        ban.duration_secs = Some(30);
        let recorded = store.record(&ban, 1).unwrap();
        assert!(store.deactivate(recorded.id).unwrap());
        assert!(!store.deactivate(recorded.id).unwrap());
        assert!(store.expired_bans(130).unwrap().is_empty());
    }
}
