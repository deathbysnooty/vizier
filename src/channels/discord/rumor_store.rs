//! Private rumor records, guesses, cooldowns, and opt-outs in `.runtime/rumor.db`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const TAGGED_GUESS_LIMIT: u8 = 3;
const OTHER_GUESS_LIMIT: u8 = 1;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS rumors (
        post_message_id INTEGER PRIMARY KEY,
        guild_id INTEGER NOT NULL,
        author_id INTEGER NOT NULL,
        target_id INTEGER,
        text TEXT NOT NULL,
        post_channel_id INTEGER NOT NULL,
        announce_channel_id INTEGER NOT NULL,
        announce_message_id INTEGER,
        log_channel_id INTEGER NOT NULL,
        log_message_id INTEGER NOT NULL,
        created_ts INTEGER NOT NULL,
        winner_id INTEGER,
        taking_down INTEGER NOT NULL DEFAULT 0,
        removed INTEGER NOT NULL DEFAULT 0);
    CREATE INDEX IF NOT EXISTS rumors_by_author ON rumors (author_id, created_ts);
    CREATE TABLE IF NOT EXISTS rumor_guesses (
        post_message_id INTEGER NOT NULL REFERENCES rumors (post_message_id),
        guesser_id INTEGER NOT NULL,
        picker_id INTEGER NOT NULL,
        PRIMARY KEY (post_message_id, picker_id)) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS rumor_guesses_by_guesser ON rumor_guesses (post_message_id, guesser_id);
    CREATE TABLE IF NOT EXISTS rumor_optouts (user_id INTEGER PRIMARY KEY);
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

pub fn opted_out(conn: &Connection, user_id: u64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM rumor_optouts WHERE user_id = ?1)",
        [user_id as i64],
        |row| row.get(0),
    )
}

pub fn toggle_optout(conn: &mut Connection, user_id: u64) -> rusqlite::Result<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let deleted = tx.execute(
        "DELETE FROM rumor_optouts WHERE user_id = ?1",
        [user_id as i64],
    )?;
    let is_opted_out = deleted == 0;
    if is_opted_out {
        tx.execute(
            "INSERT INTO rumor_optouts (user_id) VALUES (?1)",
            [user_id as i64],
        )?;
    }
    tx.commit()?;
    Ok(is_opted_out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rumor {
    pub guild_id: u64,
    pub author_id: u64,
    pub target_id: Option<u64>,
    pub text: String,
    pub post_channel_id: u64,
    pub post_message_id: u64,
    pub announce_channel_id: u64,
    pub announce_message_id: Option<u64>,
    pub log_channel_id: u64,
    pub log_message_id: u64,
    pub created_ts: i64,
    pub winner_id: Option<u64>,
}

fn active_row(
    conn: &Connection,
    guild_id: u64,
    post_message_id: u64,
) -> rusqlite::Result<Option<(Rumor, bool)>> {
    conn.query_row(
        "SELECT author_id, target_id, text, post_channel_id, announce_channel_id, announce_message_id,
                log_channel_id, log_message_id, created_ts, winner_id, taking_down
         FROM rumors WHERE guild_id = ?1 AND post_message_id = ?2 AND removed = 0",
        params![guild_id as i64, post_message_id as i64],
        |row| {
            Ok((
                Rumor {
                    guild_id,
                    post_message_id,
                    author_id: row.get::<_, i64>(0)? as u64,
                    target_id: row.get::<_, Option<i64>>(1)?.map(|id| id as u64),
                    text: row.get(2)?,
                    post_channel_id: row.get::<_, i64>(3)? as u64,
                    announce_channel_id: row.get::<_, i64>(4)? as u64,
                    announce_message_id: row.get::<_, Option<i64>>(5)?.map(|id| id as u64),
                    log_channel_id: row.get::<_, i64>(6)? as u64,
                    log_message_id: row.get::<_, i64>(7)? as u64,
                    created_ts: row.get(8)?,
                    winner_id: row.get::<_, Option<i64>>(9)?.map(|id| id as u64),
                },
                row.get(10)?,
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
                announce_channel_id, announce_message_id, log_channel_id, log_message_id, created_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                rumor.post_message_id as i64,
                rumor.guild_id as i64,
                self.author_id as i64,
                rumor.target_id.map(|id| id as i64),
                rumor.text,
                rumor.post_channel_id as i64,
                rumor.announce_channel_id as i64,
                rumor.announce_message_id.map(|id| id as i64),
                rumor.log_channel_id as i64,
                rumor.log_message_id as i64,
                rumor.created_ts,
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

pub fn guesses_left(conn: &Connection, rumor: &Rumor, actor_id: u64) -> rusqlite::Result<u8> {
    let limit = if rumor.target_id == Some(actor_id) {
        TAGGED_GUESS_LIMIT
    } else {
        OTHER_GUESS_LIMIT
    };
    let used = conn.query_row(
        "SELECT COUNT(*) FROM rumor_guesses WHERE post_message_id = ?1 AND guesser_id = ?2",
        params![rumor.post_message_id as i64, actor_id as i64],
        |row| row.get(0),
    )?;
    Ok(limit.saturating_sub(used))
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
    if actor_id == rumor.author_id {
        return Ok(GuessOutcome::Forbidden);
    }
    if rumor.winner_id.is_some() {
        return Ok(GuessOutcome::Revealed);
    }
    let remaining = guesses_left(&tx, &rumor, actor_id)?;
    if remaining == 0 {
        return Ok(GuessOutcome::Exhausted);
    }
    let inserted = tx.execute(
        "INSERT INTO rumor_guesses (post_message_id, guesser_id, picker_id) VALUES (?1, ?2, ?3)
         ON CONFLICT(post_message_id, picker_id) DO NOTHING",
        params![post_message_id as i64, actor_id as i64, picker_id as i64],
    )?;
    if inserted == 0 {
        return Ok(GuessOutcome::Duplicate);
    }
    let outcome = if guessed_id == rumor.author_id {
        rumor.winner_id = Some(actor_id);
        tx.execute(
            "UPDATE rumors SET winner_id = ?1 WHERE post_message_id = ?2",
            params![actor_id as i64, post_message_id as i64],
        )?;
        GuessOutcome::Correct(rumor)
    } else {
        GuessOutcome::Wrong {
            remaining: remaining - 1,
        }
    };
    tx.commit()?;
    Ok(outcome)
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
    if rumor.target_id != Some(actor_id) && !is_staff {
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
            target_id: Some(3),
            text: "Apparently has a secret medal for napping. 💤".to_owned(),
            post_channel_id: 4,
            post_message_id: 5,
            announce_channel_id: 6,
            announce_message_id: Some(7),
            log_channel_id: 8,
            log_message_id: 9,
            created_ts: 1_000,
            winner_id: None,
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
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(rumor.clone()));
        assert_eq!(guesses_left(&conn, &rumor, 3).unwrap(), 2);
        assert_eq!(guesses_left(&conn, &rumor, 4).unwrap(), 1);
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 50).unwrap(),
            GuessOutcome::Duplicate
        );
    }

    #[test]
    fn each_user_has_a_separate_limit_for_each_rumor() {
        let store = store(Connection::open_in_memory().unwrap());
        let rumor = rumor();
        record(&store, &rumor);
        record(
            &store,
            &Rumor {
                author_id: 20,
                post_message_id: 15,
                ..rumor.clone()
            },
        );
        let mut conn = store.db.lock();

        assert_eq!(
            guess(&mut conn, 1, 5, 4, 99, 40).unwrap(),
            GuessOutcome::Wrong { remaining: 0 }
        );
        assert_eq!(
            guess(&mut conn, 1, 5, 4, 2, 41).unwrap(),
            GuessOutcome::Exhausted
        );
        assert_eq!(guesses_left(&conn, &rumor, 3).unwrap(), 3);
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
        assert_eq!(
            guess(&mut conn, 1, 5, 6, 99, 54).unwrap(),
            GuessOutcome::Wrong { remaining: 0 }
        );
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(rumor));
        assert_eq!(
            guess(&mut conn, 1, 15, 4, 99, 55).unwrap(),
            GuessOutcome::Wrong { remaining: 0 }
        );
    }

    #[test]
    fn an_author_cannot_guess_even_if_tagged() {
        let store = store(Connection::open_in_memory().unwrap());
        let rumor = Rumor {
            target_id: Some(2),
            ..rumor()
        };
        record(&store, &rumor);
        let mut conn = store.db.lock();
        assert_eq!(
            guess(&mut conn, 1, 5, 2, 2, 50).unwrap(),
            GuessOutcome::Forbidden
        );
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(rumor));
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
            winner_id: Some(3),
            ..rumor
        };
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 52).unwrap(),
            GuessOutcome::Correct(revealed.clone())
        );
        assert_eq!(
            guess(&mut conn, 1, 5, 4, 2, 53).unwrap(),
            GuessOutcome::Revealed
        );
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(revealed));
    }

    #[test]
    fn concurrent_submissions_from_one_picker_count_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rumor.db");
        let store = store(open_connection(&path).unwrap());
        let rumor = rumor();
        record(&store, &rumor);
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
        assert_eq!(guesses_left(&store.db.lock(), &rumor, 3).unwrap(), 2);
    }

    #[test]
    fn simultaneous_correct_guesses_have_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rumor.db");
        let store = store(open_connection(&path).unwrap());
        record(&store, &rumor());
        let first = open_connection(&path).unwrap();
        let second = open_connection(&path).unwrap();
        let ready = Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let submit = |mut conn, actor_id, picker_id| {
                ready.wait();
                guess(&mut conn, 1, 5, actor_id, 2, picker_id).unwrap()
            };
            let first = scope.spawn(move || submit(first, 3, 50));
            let second = scope.spawn(move || submit(second, 4, 51));
            (first.join().unwrap(), second.join().unwrap())
        });
        let (stored, expected_winner) = match (first, second) {
            (GuessOutcome::Correct(rumor), GuessOutcome::Revealed) => (rumor, 3),
            (GuessOutcome::Revealed, GuessOutcome::Correct(rumor)) => (rumor, 4),
            outcomes => panic!("expected one winner, got {outcomes:?}"),
        };
        assert_eq!(stored.winner_id, Some(expected_winner));
        assert_eq!(get(&store.db.lock(), 1, 5).unwrap(), Some(stored));
    }

    #[test]
    fn untagged_rumors_allow_one_guess_each_and_staff_takedown() {
        let store = store(Connection::open_in_memory().unwrap());
        let rumor = Rumor {
            target_id: None,
            ..rumor()
        };
        record(&store, &rumor);
        let mut conn = store.db.lock();
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(rumor.clone()));
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 99, 50).unwrap(),
            GuessOutcome::Wrong { remaining: 0 }
        );
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 2, 51).unwrap(),
            GuessOutcome::Exhausted
        );
        let caught = Rumor {
            winner_id: Some(4),
            ..rumor
        };
        assert_eq!(
            guess(&mut conn, 1, 5, 4, 2, 52).unwrap(),
            GuessOutcome::Correct(caught.clone())
        );
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 4, false).unwrap(),
            TakeDownOutcome::Forbidden
        );
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 2, false).unwrap(),
            TakeDownOutcome::Forbidden
        );
        assert_eq!(
            claim_take_down(&mut conn, 1, 5, 10, true).unwrap(),
            TakeDownOutcome::Claimed(caught)
        );
    }

    #[test]
    fn optout_toggles_persist_and_leave_existing_rumors_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rumor.db");
        let rumor = rumor();
        {
            let store = store(open_connection(&path).unwrap());
            record(&store, &rumor);
            let mut conn = store.db.lock();
            assert!(!opted_out(&conn, 3).unwrap());
            assert!(toggle_optout(&mut conn, 3).unwrap());
        }
        let mut conn = open_connection(&path).unwrap();
        assert!(opted_out(&conn, 3).unwrap());
        assert!(!opted_out(&conn, 4).unwrap());
        assert_eq!(get(&conn, 1, 5).unwrap(), Some(rumor));
        assert_eq!(
            guess(&mut conn, 1, 5, 3, 99, 50).unwrap(),
            GuessOutcome::Wrong { remaining: 2 }
        );
        assert!(!toggle_optout(&mut conn, 3).unwrap());
        assert!(!opted_out(&conn, 3).unwrap());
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
