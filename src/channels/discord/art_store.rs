//! Private drawing links and their Discord delivery state.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{Result, error::VizierError};

const LIFETIME: i64 = 24 * 60 * 60;
const COOLDOWN: i64 = 60;
// Keep an expired link distinguishable from an unknown one for another day.
const RETENTION: i64 = 2 * LIFETIME;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS canvases (
        token TEXT PRIMARY KEY NOT NULL,
        user INTEGER NOT NULL,
        guild INTEGER NOT NULL,
        channel INTEGER NOT NULL,
        nonce TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        claimed_at INTEGER,
        uncertain_at INTEGER,
        posted_at INTEGER,
        posted_guild INTEGER,
        posted_channel INTEGER,
        message_id INTEGER,
        CHECK ((posted_at IS NULL) = (message_id IS NULL)),
        CHECK ((posted_at IS NULL) = (posted_guild IS NULL)),
        CHECK ((posted_at IS NULL) = (posted_channel IS NULL)),
        CHECK (posted_at IS NULL OR claimed_at IS NULL),
        CHECK (uncertain_at IS NULL OR claimed_at IS NOT NULL)
    );
    CREATE INDEX IF NOT EXISTS art_user ON canvases(user, created_at);
    CREATE INDEX IF NOT EXISTS art_created ON canvases(created_at);
";

static DB: OnceLock<Store> = OnceLock::new();

pub fn db() -> Option<&'static Store> {
    DB.get()
}

pub fn open(workspace: &str) -> Result<()> {
    if DB.get().is_none() {
        let runtime = crate::utils::build_path(workspace, &[".runtime"]);
        let store = Store::open_at(&runtime)?;
        store.recover(chrono::Utc::now().timestamp())?;
        let _ = DB.set(store);
    }
    Ok(())
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Canvas {
    pub user: u64,
    pub guild: u64,
    pub channel: u64,
    pub nonce: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Post {
    pub guild: u64,
    pub channel: u64,
    pub message: u64,
}

impl Post {
    pub fn url(self) -> String {
        format!(
            "https://discord.com/channels/{}/{}/{}",
            self.guild, self.channel, self.message
        )
    }
}

pub enum Issue {
    Open(String),
    Posting,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Missing,
    Expired,
    Open { guild: u64 },
    Posting { guild: u64 },
    Unconfirmed { guild: u64 },
    Posted(Post),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Claim {
    Missing,
    Expired,
    Claimed(Canvas),
    Posting,
    Unconfirmed,
    Posted(Post),
    Cooldown,
}

struct Row {
    canvas: Canvas,
    created_at: i64,
    claimed: bool,
    uncertain: bool,
    post: Option<Post>,
}

impl Row {
    fn status(&self, now: i64) -> Lookup {
        let guild = self.canvas.guild;
        if self.created_at <= now - LIFETIME {
            Lookup::Expired
        } else if let Some(post) = self.post {
            Lookup::Posted(post)
        } else if self.uncertain {
            Lookup::Unconfirmed { guild }
        } else if self.claimed {
            Lookup::Posting { guild }
        } else {
            Lookup::Open { guild }
        }
    }
}

fn store_error(err: impl std::error::Error) -> VizierError {
    VizierError(format!("art storage: {err}"))
}

fn read_row(conn: &Connection, token: &str) -> Result<Option<Row>> {
    conn.query_row(
        "SELECT user, guild, channel, nonce, created_at, claimed_at IS NOT NULL,
            uncertain_at IS NOT NULL, message_id, posted_guild, posted_channel
         FROM canvases WHERE token = ?1",
        [token],
        |row| {
            let post = match row.get::<_, Option<i64>>(7)? {
                Some(message) => Some(Post {
                    guild: row.get::<_, i64>(8)? as u64,
                    channel: row.get::<_, i64>(9)? as u64,
                    message: message as u64,
                }),
                None => None,
            };
            Ok(Row {
                canvas: Canvas {
                    user: row.get::<_, i64>(0)? as u64,
                    guild: row.get::<_, i64>(1)? as u64,
                    channel: row.get::<_, i64>(2)? as u64,
                    nonce: row.get(3)?,
                },
                created_at: row.get(4)?,
                claimed: row.get(5)?,
                uncertain: row.get(6)?,
                post,
            })
        },
    )
    .optional()
    .map_err(store_error)
}

fn purge(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM canvases WHERE created_at <= ?1
         AND (claimed_at IS NULL OR uncertain_at IS NOT NULL)
         AND COALESCE(uncertain_at, posted_at, created_at) <= ?2",
        params![now - RETENTION, now - LIFETIME],
    )
    .map_err(store_error)?;
    Ok(())
}

impl Store {
    fn open_at(runtime: &Path) -> Result<Self> {
        std::fs::create_dir_all(runtime).map_err(store_error)?;
        Self::prepare(Connection::open(runtime.join("art.db")).map_err(store_error)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory().map_err(store_error)?)
    }

    fn prepare(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )
        .map_err(store_error)?;
        conn.execute_batch(SCHEMA).map_err(store_error)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn recover(&self, now: i64) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        // This process owns delivery. A claim inherited at startup may have
        // reached Discord, so retire that link and give the post time to appear.
        tx.execute(
            "UPDATE canvases SET uncertain_at = ?1
             WHERE claimed_at IS NOT NULL AND uncertain_at IS NULL",
            [now],
        )
        .map_err(store_error)?;
        purge(&tx, now)?;
        tx.commit().map_err(store_error)
    }

    pub fn issue(&self, user: u64, guild: u64, channel: u64, now: i64) -> Result<Issue> {
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        purge(&tx, now)?;
        let existing = tx
            .query_row(
                "SELECT token, claimed_at IS NOT NULL FROM canvases
                 WHERE user = ?1 AND posted_at IS NULL AND uncertain_at IS NULL AND created_at > ?2
                 ORDER BY created_at DESC LIMIT 1",
                params![user as i64, now - LIFETIME],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )
            .optional()
            .map_err(store_error)?;
        let issued = match existing {
            Some((_, true)) => Issue::Posting,
            Some((token, false)) => {
                tx.execute(
                    "UPDATE canvases SET guild = ?2, channel = ?3, created_at = ?4 WHERE token = ?1",
                    params![token, guild as i64, channel as i64, now],
                )
                .map_err(store_error)?;
                Issue::Open(token)
            }
            None => Issue::Open(insert(&tx, user, guild, channel, now)?),
        };
        tx.commit().map_err(store_error)?;
        Ok(issued)
    }

    pub fn lookup(&self, token: &str, now: i64) -> Result<Lookup> {
        Ok(read_row(&self.conn.lock(), token)?.map_or(Lookup::Missing, |row| row.status(now)))
    }

    /// This transaction fixes the target and reserves delivery before any
    /// Discord request. Keep a claim after an interruption, when we cannot
    /// know whether Discord already received the drawing.
    pub fn claim(&self, token: &str, now: i64) -> Result<Claim> {
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        let Some(row) = read_row(&tx, token)? else {
            return Ok(Claim::Missing);
        };
        match row.status(now) {
            Lookup::Missing => return Ok(Claim::Missing),
            Lookup::Expired => return Ok(Claim::Expired),
            Lookup::Posting { .. } => return Ok(Claim::Posting),
            Lookup::Unconfirmed { .. } => return Ok(Claim::Unconfirmed),
            Lookup::Posted(post) => return Ok(Claim::Posted(post)),
            Lookup::Open { .. } => {}
        }
        // An older canvas may still be sending when its 24 hours run out.
        let (posting, cooling_down): (bool, bool) = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM canvases
                            WHERE user = ?1 AND claimed_at IS NOT NULL AND uncertain_at IS NULL),
                        EXISTS(SELECT 1 FROM canvases
                            WHERE user = ?1 AND COALESCE(posted_at, uncertain_at) > ?2)",
                params![row.canvas.user as i64, now - COOLDOWN],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(store_error)?;
        if posting {
            return Ok(Claim::Posting);
        }
        if cooling_down {
            return Ok(Claim::Cooldown);
        }
        tx.execute(
            "UPDATE canvases SET claimed_at = ?2 WHERE token = ?1",
            params![token, now],
        )
        .map_err(store_error)?;
        tx.commit().map_err(store_error)?;
        Ok(Claim::Claimed(row.canvas))
    }

    /// Only release when delivery failed and the caller has stopped sending.
    pub fn release(&self, token: &str) -> Result<()> {
        let changed = self
            .conn
            .lock()
            .execute(
                "UPDATE canvases SET claimed_at = NULL
                 WHERE token = ?1 AND claimed_at IS NOT NULL AND uncertain_at IS NULL",
                [token],
            )
            .map_err(store_error)?;
        check_claim(changed)
    }

    pub fn finish(&self, token: &str, post: Post, now: i64) -> Result<()> {
        let changed = self
            .conn
            .lock()
            .execute(
                "UPDATE canvases SET claimed_at = NULL, posted_at = ?2, message_id = ?3,
                    posted_guild = ?4, posted_channel = ?5
                 WHERE token = ?1 AND claimed_at IS NOT NULL AND uncertain_at IS NULL",
                params![
                    token,
                    now,
                    post.message as i64,
                    post.guild as i64,
                    post.channel as i64
                ],
            )
            .map_err(store_error)?;
        check_claim(changed)
    }
}

fn insert(conn: &Connection, user: u64, guild: u64, channel: u64, now: i64) -> Result<String> {
    loop {
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        // Discord can deduplicate a retry without receiving any part of the link token.
        let nonce = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 18]>());
        let inserted = conn
            .execute(
                "INSERT INTO canvases(token, user, guild, channel, nonce, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(token) DO NOTHING",
                params![token, user as i64, guild as i64, channel as i64, nonce, now],
            )
            .map_err(store_error)?;
        if inserted == 1 {
            return Ok(token);
        }
    }
}

fn check_claim(changed: usize) -> Result<()> {
    if changed != 1 {
        return Err(VizierError("art storage: no active post claim".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(store: &Store, user: u64, guild: u64, channel: u64, now: i64) -> String {
        let Issue::Open(token) = store.issue(user, guild, channel, now).unwrap() else {
            panic!("expected an open canvas");
        };
        token
    }

    #[test]
    fn reuses_retargets_and_renews_the_link() {
        let store = Store::in_memory().unwrap();
        let token = issue(&store, 1, 2, 3, 10);
        assert_eq!(URL_SAFE_NO_PAD.decode(&token).unwrap().len(), 32);
        assert!(token == issue(&store, 1, 5, 6, 20));
        assert!(token != issue(&store, 7, 5, 6, 20));
        let Claim::Claimed(canvas) = store.claim(&token, 10 + LIFETIME).unwrap() else {
            panic!("expected the renewed link to be open");
        };
        assert_eq!((canvas.user, canvas.guild, canvas.channel), (1, 5, 6));
    }

    #[test]
    fn expires_and_purges_old_links() {
        let store = Store::in_memory().unwrap();
        let token = issue(&store, 1, 2, 3, 10);
        assert_eq!(
            store.lookup(&token, 9 + LIFETIME).unwrap(),
            Lookup::Open { guild: 2 }
        );
        assert_eq!(
            store.lookup(&token, 10 + LIFETIME).unwrap(),
            Lookup::Expired
        );
        assert_eq!(store.claim(&token, 10 + LIFETIME).unwrap(), Claim::Expired);
        assert!(token != issue(&store, 1, 4, 5, 10 + LIFETIME));
        assert_eq!(
            store.lookup(&token, 10 + LIFETIME).unwrap(),
            Lookup::Expired
        );
        issue(&store, 6, 4, 5, 10 + RETENTION);
        assert_eq!(
            store.lookup(&token, 10 + RETENTION).unwrap(),
            Lookup::Missing
        );
    }

    #[test]
    fn simultaneous_saves_can_only_claim_once() {
        let dir = tempfile::tempdir().unwrap();
        let first = Store::open_at(dir.path()).unwrap();
        let second = Store::open_at(dir.path()).unwrap();
        let token = issue(&first, 1, 2, 3, 10);
        let barrier = std::sync::Barrier::new(2);
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                barrier.wait();
                first.claim(&token, 11).unwrap()
            });
            barrier.wait();
            let b = second.claim(&token, 11).unwrap();
            (a.join().unwrap(), b)
        });
        assert!(matches!(
            (a, b),
            (Claim::Posting, Claim::Claimed(_)) | (Claim::Claimed(_), Claim::Posting)
        ));
        assert!(matches!(first.issue(1, 9, 9, 11).unwrap(), Issue::Posting));
        let post = Post {
            guild: 8,
            channel: 9,
            message: 4,
        };
        first.finish(&token, post, 12).unwrap();
        assert_eq!(second.claim(&token, 13).unwrap(), Claim::Posted(post));
        assert_eq!(second.lookup(&token, 13).unwrap(), Lookup::Posted(post));
        let origin = read_row(&second.conn.lock(), &token)
            .unwrap()
            .unwrap()
            .canvas;
        assert_eq!((origin.guild, origin.channel), (2, 3));
    }

    #[test]
    fn failed_send_releases_the_link_and_keeps_its_nonce() {
        let store = Store::in_memory().unwrap();
        let token = issue(&store, 1, 2, 3, 10);
        let claimed = store.claim(&token, 11).unwrap();
        assert!(matches!(claimed, Claim::Claimed(_)));
        store.release(&token).unwrap();
        assert_eq!(store.lookup(&token, 11).unwrap(), Lookup::Open { guild: 2 });
        assert_eq!(store.claim(&token, 12).unwrap(), claimed);
    }

    #[test]
    fn restart_keeps_links_claims_and_post_references() {
        let dir = tempfile::tempdir().unwrap();
        let first = Store::open_at(dir.path()).unwrap();
        let open = issue(&first, 1, 2, 3, 10);
        let posting = issue(&first, 4, 2, 3, 10);
        let posted = issue(&first, 5, 2, 3, 10);
        assert!(matches!(
            first.claim(&posting, 11).unwrap(),
            Claim::Claimed(_)
        ));
        assert!(matches!(
            first.claim(&posted, 11).unwrap(),
            Claim::Claimed(_)
        ));
        let post = Post {
            guild: 2,
            channel: 3,
            message: 9,
        };
        first.finish(&posted, post, 12).unwrap();
        drop(first);
        let reopened = Store::open_at(dir.path()).unwrap();
        reopened.recover(13).unwrap();
        assert_eq!(
            reopened.lookup(&open, 13).unwrap(),
            Lookup::Open { guild: 2 }
        );
        assert_eq!(
            reopened.lookup(&posting, 13).unwrap(),
            Lookup::Unconfirmed { guild: 2 }
        );
        assert_eq!(reopened.claim(&posting, 13).unwrap(), Claim::Unconfirmed);
        assert_eq!(reopened.lookup(&posted, 13).unwrap(), Lookup::Posted(post));
        let replacement = issue(&reopened, 4, 2, 3, 13);
        assert!(replacement != posting);
        assert_eq!(
            reopened.claim(&replacement, 12 + COOLDOWN).unwrap(),
            Claim::Cooldown
        );
        assert!(matches!(
            reopened.claim(&replacement, 13 + COOLDOWN).unwrap(),
            Claim::Claimed(_)
        ));
    }

    #[test]
    fn cooldown_spans_channels_and_guilds_even_after_the_first_link_expires() {
        let store = Store::in_memory().unwrap();
        let token = issue(&store, 1, 2, 3, 10);
        assert!(matches!(
            store.claim(&token, 9 + LIFETIME).unwrap(),
            Claim::Claimed(_)
        ));
        let second = issue(&store, 1, 5, 6, 10 + LIFETIME);
        assert_eq!(store.claim(&second, 10 + LIFETIME).unwrap(), Claim::Posting);
        let post = Post {
            guild: 2,
            channel: 3,
            message: 4,
        };
        store.finish(&token, post, 10 + LIFETIME).unwrap();
        assert_eq!(
            store.claim(&second, 9 + LIFETIME + COOLDOWN).unwrap(),
            Claim::Cooldown
        );
        assert!(matches!(
            store.claim(&second, 10 + LIFETIME + COOLDOWN).unwrap(),
            Claim::Claimed(_)
        ));
    }
}
