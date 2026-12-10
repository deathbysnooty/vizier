CREATE TABLE IF NOT EXISTS dd_raid_schedule (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    seed INTEGER NOT NULL
);
INSERT OR IGNORE INTO dd_raid_schedule (id, seed) VALUES (1, random());
