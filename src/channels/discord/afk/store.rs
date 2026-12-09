use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serenity::all::{ChannelId, GuildId, UserId};

const NOTICE_INTERVAL_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Copy, Debug, Hash)]
pub(super) struct MemberKey(pub GuildId, pub UserId);

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Away {
    pub reason: String,
    pub since_ms: i64,
    pub name: String,
    pub previous_nick: Option<String>,
    pub afk_nick: Option<String>,
    pub prefix: String,
}

pub(super) struct Store(Mutex<Connection>);

impl Store {
    pub fn open(workspace: &str) -> anyhow::Result<Self> {
        let directory = crate::utils::build_path(workspace, &[".runtime"]);
        std::fs::create_dir_all(&directory)?;
        let conn = Connection::open(directory.join("afk.db"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS away (
                guild_id INTEGER NOT NULL, user_id INTEGER NOT NULL,
                reason TEXT NOT NULL, since_ms INTEGER NOT NULL, name TEXT NOT NULL,
                previous_nick TEXT, afk_nick TEXT, prefix TEXT NOT NULL,
                mentions INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (guild_id, user_id));
             CREATE TABLE IF NOT EXISTS notices (
                guild_id INTEGER NOT NULL, user_id INTEGER NOT NULL, channel_id INTEGER NOT NULL,
                sent_ms INTEGER NOT NULL, PRIMARY KEY (guild_id, user_id, channel_id));
             CREATE INDEX IF NOT EXISTS notices_expiry ON notices (sent_ms);",
        )?;
        Ok(Self(Mutex::new(conn)))
    }

    pub fn get(
        &self,
        MemberKey(guild, user): MemberKey,
        latest_ms: i64,
    ) -> rusqlite::Result<Option<Away>> {
        self.0
            .lock()
            .prepare_cached(
                "SELECT reason, since_ms, name, previous_nick, afk_nick, prefix FROM away
             WHERE guild_id = ?1 AND user_id = ?2 AND since_ms <= ?3",
            )?
            .query_row(
                params![guild.get() as i64, user.get() as i64, latest_ms],
                |row| {
                    Ok(Away {
                        reason: row.get(0)?,
                        since_ms: row.get(1)?,
                        name: row.get(2)?,
                        previous_nick: row.get(3)?,
                        afk_nick: row.get(4)?,
                        prefix: row.get(5)?,
                    })
                },
            )
            .optional()
    }

    pub fn set(&self, MemberKey(guild, user): MemberKey, entry: &Away) -> rusqlite::Result<()> {
        self.0.lock().execute(
            "INSERT INTO away (guild_id, user_id, reason, since_ms, name, previous_nick, afk_nick, prefix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (guild_id, user_id) DO UPDATE SET
                reason = excluded.reason, since_ms = excluded.since_ms, name = excluded.name,
                previous_nick = excluded.previous_nick, afk_nick = excluded.afk_nick,
                prefix = excluded.prefix, mentions = 0",
            params![guild.get() as i64, user.get() as i64, entry.reason, entry.since_ms, entry.name, entry.previous_nick, entry.afk_nick, entry.prefix],
        )?;
        Ok(())
    }

    pub fn guild_has_away_members(&self, guild: GuildId) -> rusqlite::Result<bool> {
        self.0.lock().query_row(
            "SELECT EXISTS(SELECT 1 FROM away WHERE guild_id = ?1)",
            [guild.get() as i64],
            |row| row.get(0),
        )
    }

    pub fn clear(&self, MemberKey(guild, user): MemberKey) -> rusqlite::Result<i64> {
        self.0.lock().query_row(
            "DELETE FROM away WHERE guild_id = ?1 AND user_id = ?2 RETURNING mentions",
            params![guild.get() as i64, user.get() as i64],
            |row| row.get(0),
        )
    }

    /// Counts the mention even when the reminder is on cooldown. Reserve the
    /// reminder in the same transaction so simultaneous messages can't both send it.
    pub fn mention(
        &self,
        MemberKey(guild, user): MemberKey,
        channel: ChannelId,
        posted_ms: i64,
        now_ms: i64,
    ) -> rusqlite::Result<Option<(String, String, i64)>> {
        let mut conn = self.0.lock();
        let tx = conn.transaction()?;
        let entry = tx.query_row(
            "UPDATE away SET mentions = mentions + 1 WHERE guild_id = ?1 AND user_id = ?2 AND since_ms <= ?3
             RETURNING name, reason, since_ms",
            params![guild.get() as i64, user.get() as i64, posted_ms], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        let Some(entry) = entry else { return Ok(None) };

        tx.execute(
            "DELETE FROM notices WHERE sent_ms <= ?1",
            [now_ms - NOTICE_INTERVAL_MS],
        )?;
        let claimed = tx.execute(
            "INSERT INTO notices (guild_id, user_id, channel_id, sent_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (guild_id, user_id, channel_id) DO NOTHING",
            params![
                guild.get() as i64,
                user.get() as i64,
                channel.get() as i64,
                now_ms
            ],
        )? != 0;
        tx.commit()?;
        Ok(claimed.then_some(entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: MemberKey = MemberKey(GuildId::new(1), UserId::new(2));
    const CHANNEL: ChannelId = ChannelId::new(3);
    const SINCE_MS: i64 = 10_000;

    fn entry() -> Away {
        Away {
            reason: "Tea break".into(),
            since_ms: SINCE_MS,
            name: "Member".into(),
            previous_nick: None,
            afk_nick: Some("[AFK] Member".into()),
            prefix: "[AFK] ".into(),
        }
    }

    #[test]
    fn mention_cooldown_is_per_member_and_channel_and_counts_silent_mentions() {
        let workspace = tempfile::tempdir().unwrap();
        let db = Store::open(workspace.path().to_str().unwrap()).unwrap();
        let entry = entry();
        let other_member = MemberKey(KEY.0, UserId::new(4));
        db.set(KEY, &entry).unwrap();
        db.set(other_member, &entry).unwrap();
        let first = SINCE_MS + 1_000;
        assert!(
            db.mention(KEY, CHANNEL, SINCE_MS - 1, first)
                .unwrap()
                .is_none()
        );
        assert!(db.mention(KEY, CHANNEL, first, first).unwrap().is_some());
        assert!(
            db.mention(KEY, ChannelId::new(5), first, first)
                .unwrap()
                .is_some()
        );
        assert!(
            db.mention(other_member, CHANNEL, first, first)
                .unwrap()
                .is_some()
        );
        let last = first + NOTICE_INTERVAL_MS;
        assert!(
            db.mention(KEY, CHANNEL, last - 1, last - 1)
                .unwrap()
                .is_none()
        );
        assert!(db.mention(KEY, CHANNEL, last, last).unwrap().is_some());
        assert_eq!(db.clear(KEY).unwrap(), 4);
    }

    #[test]
    fn away_state_mention_count_and_cooldown_survive_reopen() {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().to_str().unwrap();
        let mut entry = entry();
        entry.previous_nick = Some("Member".into());
        {
            let db = Store::open(path).unwrap();
            db.set(KEY, &entry).unwrap();
            assert!(
                db.mention(KEY, CHANNEL, SINCE_MS, SINCE_MS)
                    .unwrap()
                    .is_some()
            );
        }
        let db = Store::open(path).unwrap();
        assert_eq!(db.get(KEY, i64::MAX).unwrap(), Some(entry));
        assert!(
            db.mention(KEY, CHANNEL, SINCE_MS + 1, SINCE_MS + 1)
                .unwrap()
                .is_none()
        );
        assert_eq!(db.clear(KEY).unwrap(), 2);
        assert!(db.get(KEY, i64::MAX).unwrap().is_none());
    }
}
