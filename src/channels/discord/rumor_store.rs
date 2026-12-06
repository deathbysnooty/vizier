//! Private rumor records, cooldown history, and guesses in `.runtime/rumor.db`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub const GUESS_LIMIT: u8 = 3;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS rumors (
        post_message_id INTEGER PRIMARY KEY,
        guild_id INTEGER NOT NULL,
        author_id INTEGER NOT NULL,
        target_id INTEGER NOT NULL,
        text TEXT NOT NULL,
        post_channel_id INTEGER NOT NULL,
        announce_channel_id INTEGER NOT NULL,
        announce_message_id INTEGER,
        log_channel_id INTEGER NOT NULL,
        log_message_id INTEGER NOT NULL,
        created_ts INTEGER NOT NULL,
        guesses_left INTEGER NOT NULL CHECK(guesses_left BETWEEN 0 AND 3),
        revealed INTEGER NOT NULL,
        taking_down INTEGER NOT NULL DEFAULT 0,
        removed INTEGER NOT NULL DEFAULT 0);
    CREATE INDEX IF NOT EXISTS rumors_by_author ON rumors (author_id, created_ts);
    CREATE TABLE IF NOT EXISTS rumor_guesses (
        post_message_id INTEGER NOT NULL REFERENCES rumors (post_message_id),
        picker_id INTEGER NOT NULL,
        PRIMARY KEY (post_message_id, picker_id)) WITHOUT ROWID;
";

static STORE: OnceLock<Store> = OnceLock::new();

struct Store {
    db: Mutex<Connection>,
    pending_authors: Mutex<HashSet<u64>>,
}

fn open_connection(path: &Path) -> anyhow::Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;",
    )?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

pub fn open(workspace: &str) -> anyhow::Result<()> {
    if STORE.get().is_none() {
        let dir = crate::utils::build_path(workspace, &[".runtime"]);
        let conn = open_connection(&dir.join("rumor.db"))?;
        // A bot restart may interrupt deletion. A remaining post can be retried.
        conn.execute(
            "UPDATE rumors SET taking_down = 0 WHERE taking_down = 1",
            [],
        )?;
        let _ = STORE.set(Store {
            db: Mutex::new(conn),
            pending_authors: Mutex::default(),
        });
    }
    Ok(())
}

pub fn db() -> Option<&'static Mutex<Connection>> {
    STORE.get().map(|store| &store.db)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rumor {
    pub guild_id: u64,
    pub author_id: u64,
    pub target_id: u64,
    pub text: String,
    pub post_channel_id: u64,
    pub post_message_id: u64,
    pub announce_channel_id: u64,
    pub announce_message_id: Option<u64>,
    pub log_channel_id: u64,
    pub log_message_id: u64,
    pub created_ts: i64,
    pub guesses_left: u8,
    pub revealed: bool,
}

fn active_row(
    conn: &Connection,
    guild_id: u64,
    post_message_id: u64,
) -> rusqlite::Result<Option<(Rumor, bool)>> {
    conn.query_row(
        "SELECT author_id, target_id, text, post_channel_id, announce_channel_id, announce_message_id,
                log_channel_id, log_message_id, created_ts, guesses_left, revealed, taking_down
         FROM rumors WHERE guild_id = ?1 AND post_message_id = ?2 AND removed = 0",
        params![guild_id as i64, post_message_id as i64],
        |row| {
            Ok((
                Rumor {
                    guild_id,
                    post_message_id,
                    author_id: row.get::<_, i64>(0)? as u64,
                    target_id: row.get::<_, i64>(1)? as u64,
                    text: row.get(2)?,
                    post_channel_id: row.get::<_, i64>(3)? as u64,
                    announce_channel_id: row.get::<_, i64>(4)? as u64,
                    announce_message_id: row.get::<_, Option<i64>>(5)?.map(|id| id as u64),
                    log_channel_id: row.get::<_, i64>(6)? as u64,
                    log_message_id: row.get::<_, i64>(7)? as u64,
                    created_ts: row.get(8)?,
                    guesses_left: row.get(9)?,
                    revealed: row.get(10)?,
                },
                row.get(11)?,
            ))
        },
    )
    .optional()
}

pub fn get(
    conn: &Connection,
    guild_id: u64,
    post_message_id: u64,
) -> rusqlite::Result<Option<Rumor>> {
    Ok(active_row(conn, guild_id, post_message_id)?
        .and_then(|(rumor, taking_down)| (!taking_down).then_some(rumor)))
}

pub enum SubmissionAttempt<'a> {
    Ready(Submission<'a>),
    InProgress,
    Cooldown(i64),
    Unavailable,
}

/// Holds an author's place while Discord requests are in flight. The cooldown
/// starts only when the successful post is recorded, and dropping the guard
/// releases the reservation on every error path.
pub struct Submission<'a> {
    store: &'a Store,
    author_id: u64,
}

pub fn reserve_submission(
    author_id: u64,
    now_ts: i64,
    cooldown_secs: i64,
) -> rusqlite::Result<SubmissionAttempt<'static>> {
    match STORE.get() {
        Some(store) => store.reserve_submission(author_id, now_ts, cooldown_secs),
        None => Ok(SubmissionAttempt::Unavailable),
    }
}

impl Store {
    fn reserve_submission(
        &self,
        author_id: u64,
        now_ts: i64,
        cooldown_secs: i64,
    ) -> rusqlite::Result<SubmissionAttempt<'_>> {
        let mut pending = self.pending_authors.lock();
        if pending.contains(&author_id) {
            return Ok(SubmissionAttempt::InProgress);
        }
        let last: Option<i64> = self.db.lock().query_row(
            "SELECT MAX(created_ts) FROM rumors WHERE author_id = ?1",
            [author_id as i64],
            |row| row.get(0),
        )?;
        if let Some(last) = last {
            let remaining = last.saturating_add(cooldown_secs).saturating_sub(now_ts);
            if remaining > 0 {
                return Ok(SubmissionAttempt::Cooldown(remaining));
            }
        }
        pending.insert(author_id);
        Ok(SubmissionAttempt::Ready(Submission {
            store: self,
            author_id,
        }))
    }
}

impl Submission<'_> {
    pub fn record(&self, rumor: &Rumor) -> rusqlite::Result<()> {
        let conn = self.store.db.lock();
        conn.execute(
            "INSERT INTO rumors (post_message_id, guild_id, author_id, target_id, text, post_channel_id,
                announce_channel_id, announce_message_id, log_channel_id, log_message_id, created_ts, guesses_left, revealed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0)",
            params![
                rumor.post_message_id as i64,
                rumor.guild_id as i64,
                self.author_id as i64,
                rumor.target_id as i64,
                rumor.text,
                rumor.post_channel_id as i64,
                rumor.announce_channel_id as i64,
                rumor.announce_message_id.map(|id| id as i64),
                rumor.log_channel_id as i64,
                rumor.log_message_id as i64,
                rumor.created_ts,
                GUESS_LIMIT,
            ],
        )?;
        Ok(())
    }
}

impl Drop for Submission<'_> {
    fn drop(&mut self) {
        self.store.pending_authors.lock().remove(&self.author_id);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum GuessOutcome {
    Missing,
    Forbidden,
    Exhausted,
    Revealed,
    Duplicate,
    Wrong { remaining: u8 },
    Correct(Rumor),
}

pub fn guess(
    conn: &mut Connection,
    guild_id: u64,
    post_message_id: u64,
    actor_id: u64,
    guessed_id: u64,
    picker_id: u64,
) -> rusqlite::Result<GuessOutcome> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some((mut rumor, false)) = active_row(&tx, guild_id, post_message_id)? else {
        return Ok(GuessOutcome::Missing);
    };
    if actor_id != rumor.target_id {
        return Ok(GuessOutcome::Forbidden);
    }
    if rumor.revealed {
        return Ok(GuessOutcome::Revealed);
    }
    if rumor.guesses_left == 0 {
        return Ok(GuessOutcome::Exhausted);
    }
    let inserted = tx.execute(
        "INSERT INTO rumor_guesses (post_message_id, picker_id) VALUES (?1, ?2)
         ON CONFLICT(post_message_id, picker_id) DO NOTHING",
        params![post_message_id as i64, picker_id as i64],
    )?;
    if inserted == 0 {
        return Ok(GuessOutcome::Duplicate);
    }
    rumor.guesses_left -= 1;
    rumor.revealed = guessed_id == rumor.author_id;
    tx.execute(
        "UPDATE rumors SET guesses_left = ?1, revealed = ?2 WHERE post_message_id = ?3",
        params![rumor.guesses_left, rumor.revealed, post_message_id as i64],
    )?;
    tx.commit()?;
    Ok(if rumor.revealed {
        GuessOutcome::Correct(rumor)
    } else {
        GuessOutcome::Wrong {
            remaining: rumor.guesses_left,
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum TakeDownOutcome {
    Missing,
    Forbidden,
    InProgress,
    Claimed(Rumor),
}

pub fn claim_take_down(
    conn: &mut Connection,
    guild_id: u64,
    post_message_id: u64,
    actor_id: u64,
    is_staff: bool,
) -> rusqlite::Result<TakeDownOutcome> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some((rumor, taking_down)) = active_row(&tx, guild_id, post_message_id)? else {
        return Ok(TakeDownOutcome::Missing);
    };
    if actor_id != rumor.target_id && !is_staff {
        return Ok(TakeDownOutcome::Forbidden);
    }
    if taking_down {
        return Ok(TakeDownOutcome::InProgress);
    }
    tx.execute(
        "UPDATE rumors SET taking_down = 1 WHERE post_message_id = ?1",
        [post_message_id as i64],
    )?;
    tx.commit()?;
    Ok(TakeDownOutcome::Claimed(rumor))
}

pub fn finish_take_down(
    conn: &Connection,
    guild_id: u64,
    post_message_id: u64,
    removed: bool,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE rumors SET removed = ?1, taking_down = 0
         WHERE guild_id = ?2 AND post_message_id = ?3 AND taking_down = 1",
        params![removed, guild_id as i64, post_message_id as i64],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;

    fn store(conn: Connection) -> Store {
        conn.execute_batch(SCHEMA).unwrap();
        Store {
            db: Mutex::new(conn),
            pending_authors: Mutex::default(),
        }
    }

    fn rumor() -> Rumor {
        Rumor {
            guild_id: 1,
            author_id: 2,
            target_id: 3,
            text: "Apparently has a secret medal for napping. 💤".to_owned(),
            post_channel_id: 4,
            post_message_id: 5,
            announce_channel_id: 6,
            announce_message_id: Some(7),
            log_channel_id: 8,
            log_message_id: 9,
            created_ts: 1_000,
            guesses_left: GUESS_LIMIT,
            revealed: false,
        }
    }

    fn reserve(store: &Store, author_id: u64, now: i64) -> Submission<'_> {
        match store.reserve_submission(author_id, now, 600).unwrap() {
            SubmissionAttempt::Ready(submission) => submission,
            _ => panic!("expected a submission reservation"),
        }
    }

    fn record(store: &Store, rumor: &Rumor) {
        reserve(store, rumor.author_id, rumor.created_ts)
            .record(rumor)
            .unwrap();
    }

    #[test]
    fn store_round_trips_the_post_and_guess_history_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".runtime/rumor.db");
        let rumor = rumor();
        {
            let store = store(open_connection(&path).unwrap());
            record(&store, &rumor);
            let mut conn = store.db.lock();
            assert_eq!(get(&conn, 1, 5).unwrap(), Some(rumor.clone()));
            assert_eq!(get(&conn, 99, 5).unwrap(), None);
            assert_eq!(
                guess(&mut conn, 1, 5, 3, 99, 50).unwrap(),
                GuessOutcome::Wrong { remaining: 2 }
            );
        }
        let mut conn = open_connection(&path).unwrap();
        assert_eq!(
            get(&conn, 1, 5).unwrap(),
            Some(Rumor {
                guesses_left: 2,
                ..rumor
            })
        );
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 50).unwrap(),
            GuessOutcome::Duplicate
        );
    }

    #[test]
    fn three_wrong_guesses_keep_the_author_secret() {
        let store = store(Connection::open_in_memory().unwrap());
        record(&store, &rumor());
        let mut conn = store.db.lock();

        assert_eq!(
            guess(&mut conn, 1, 5, 4, 2, 50).unwrap(),
            GuessOutcome::Forbidden
        );
        for (picker, remaining) in [(50, 2), (51, 1), (52, 0)] {
            assert_eq!(
                guess(&mut conn, 1, 5, 3, 99, picker).unwrap(),
                GuessOutcome::Wrong { remaining }
            );
        }
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 53).unwrap(),
            GuessOutcome::Exhausted
        );
        assert!(!get(&conn, 1, 5).unwrap().unwrap().revealed);
    }

    #[test]
    fn a_correct_guess_reveals_the_author_once_even_on_the_third_attempt() {
        let store = store(Connection::open_in_memory().unwrap());
        let rumor = rumor();
        record(&store, &rumor);
        let mut conn = store.db.lock();
        for (picker, remaining) in [(50, 2), (51, 1)] {
            assert_eq!(
                guess(&mut conn, 1, 5, 3, 99, picker).unwrap(),
                GuessOutcome::Wrong { remaining }
            );
        }
        let revealed = Rumor {
            guesses_left: 0,
            revealed: true,
            ..rumor
        };
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 52).unwrap(),
            GuessOutcome::Correct(revealed.clone())
        );
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 53).unwrap(),
            GuessOutcome::Revealed
        );
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(revealed));
    }

    #[test]
    fn concurrent_submissions_from_one_picker_count_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rumor.db");
        let store = store(open_connection(&path).unwrap());
        record(&store, &rumor());
        let first = open_connection(&path).unwrap();
        let second = open_connection(&path).unwrap();
        let ready = Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let submit = |mut conn| {
                ready.wait();
                guess(&mut conn, 1, 5, 3, 99, 50).unwrap()
            };
            let first = scope.spawn(move || submit(first));
            let second = scope.spawn(move || submit(second));
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert!(results.contains(&GuessOutcome::Wrong { remaining: 2 }));
        assert!(results.contains(&GuessOutcome::Duplicate));
        assert_eq!(
            get(&store.db.lock(), 1, 5).unwrap().unwrap().guesses_left,
            2
        );
    }

    #[test]
    fn only_the_target_or_staff_can_claim_a_take_down() {
        let store = store(Connection::open_in_memory().unwrap());
        let rumor = rumor();
        record(&store, &rumor);
        let mut conn = store.db.lock();
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 2, false).unwrap(),
            TakeDownOutcome::Forbidden
        );
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 10, false).unwrap(),
            TakeDownOutcome::Forbidden
        );
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 3, false).unwrap(),
            TakeDownOutcome::Claimed(rumor.clone())
        );
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 10, true).unwrap(),
            TakeDownOutcome::InProgress
        );
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 50).unwrap(),
            GuessOutcome::Missing
        );
        finish_take_down(&conn, 1, 5, false).unwrap();
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 10, true).unwrap(),
            TakeDownOutcome::Claimed(rumor)
        );
        finish_take_down(&conn, 1, 5, true).unwrap();
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 3, false).unwrap(),
            TakeDownOutcome::Missing
        );
        assert_eq!(get(&conn, 1, 5).unwrap(), None);
    }

    #[test]
    fn cooldown_is_per_author_and_starts_only_after_recording_a_success() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rumor.db");
        let rumor = rumor();
        {
            let store = store(open_connection(&path).unwrap());
            let first = reserve(&store, 2, 900);
            assert!(matches!(
                store.reserve_submission(2, 900, 600).unwrap(),
                SubmissionAttempt::InProgress
            ));
            drop(reserve(&store, 20, 900));
            drop(first);
            record(&store, &rumor);
            let failed = reserve(&store, 20, 1_000);
            assert!(
                failed
                    .record(&Rumor {
                        author_id: 20,
                        ..rumor.clone()
                    })
                    .is_err()
            );
            assert!(matches!(
                store.reserve_submission(20, 1_000, 600).unwrap(),
                SubmissionAttempt::InProgress
            ));
            drop(failed);
            drop(reserve(&store, 20, 1_000));
            let mut conn = store.db.lock();
            assert_eq!(
                claim_take_down(&mut conn, 1, 5, 3, false).unwrap(),
                TakeDownOutcome::Claimed(rumor)
            );
            finish_take_down(&conn, 1, 5, true).unwrap();
        }
        let store = store(open_connection(&path).unwrap());
        assert!(matches!(
            store.reserve_submission(2, 1_599, 600).unwrap(),
            SubmissionAttempt::Cooldown(1)
        ));
        drop(reserve(&store, 20, 1_599));
        drop(reserve(&store, 2, 1_600));
    }
}
