CREATE TABLE IF NOT EXISTS dd_raids (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    slot INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    message_id INTEGER,
    created_at INTEGER NOT NULL,
    launch_by INTEGER NOT NULL,
    ends_at INTEGER NOT NULL,
    hp INTEGER NOT NULL CHECK (hp >= 0),
    max_hp INTEGER NOT NULL CHECK (max_hp > 0),
    final_battle INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'won', 'lost', 'cancelled')),
    finished_at INTEGER,
    settled INTEGER NOT NULL DEFAULT 0,
    reported INTEGER NOT NULL DEFAULT 0,
    UNIQUE (slot, final_battle)
);
CREATE UNIQUE INDEX IF NOT EXISTS dd_raids_one_open ON dd_raids (state) WHERE state = 'open';

CREATE TABLE IF NOT EXISTS dd_raid_hitters (
    raid_id INTEGER NOT NULL REFERENCES dd_raids (id),
    user_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    damage INTEGER NOT NULL,
    last_hit_ms INTEGER,
    power_used INTEGER NOT NULL,
    liberation_squad_id INTEGER,
    PRIMARY KEY (raid_id, user_id)
);

CREATE TABLE IF NOT EXISTS dd_raid_strikes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    raid_id INTEGER NOT NULL REFERENCES dd_raids (id),
    user_id INTEGER NOT NULL,
    squad_id INTEGER,
    at_ms INTEGER,
    damage INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS dd_raid_strike_combo ON dd_raid_strikes (raid_id, squad_id, at_ms);
