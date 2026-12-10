//! Mystery Joker cards and The Snap. OWNER: the gameplay agent.
//! The two tables below are a CONTRACT the stats page reads: keep their columns.

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_cards (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        user_id INTEGER NOT NULL, card TEXT NOT NULL, got_ts INTEGER NOT NULL,
        used_ts INTEGER, drop_id INTEGER);
    CREATE INDEX IF NOT EXISTS dd_cards_user ON dd_cards (user_id);
    CREATE TABLE IF NOT EXISTS dd_snaps (
        id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, ts INTEGER NOT NULL);
";
