CREATE TABLE IF NOT EXISTS dd_raid_takeovers (
    raid_id INTEGER PRIMARY KEY,
    guild_id INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    old_name TEXT NOT NULL,
    locked_name TEXT NOT NULL,
    taken_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('reserved', 'held', 'unverified', 'restored', 'abandoned')),
    release_raid_id INTEGER UNIQUE
);
CREATE UNIQUE INDEX IF NOT EXISTS dd_raid_takeovers_active
    ON dd_raid_takeovers (channel_id) WHERE state IN ('reserved', 'held', 'unverified');
CREATE TABLE IF NOT EXISTS dd_raid_no_channel_effect (
    raid_id INTEGER PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS dd_raid_snap_release (
    raid_id INTEGER PRIMARY KEY REFERENCES dd_raid_takeovers (raid_id)
);

-- What each locked role's overwrite was before Doom made the channel read-only,
-- so the release puts it back exactly ("had" 0 = there was no overwrite).
CREATE TABLE IF NOT EXISTS dd_raid_locks (
    raid_id INTEGER NOT NULL REFERENCES dd_raid_takeovers (raid_id),
    role_id INTEGER NOT NULL,
    had INTEGER NOT NULL,
    allow INTEGER NOT NULL,
    deny INTEGER NOT NULL,
    PRIMARY KEY (raid_id, role_id)
);
