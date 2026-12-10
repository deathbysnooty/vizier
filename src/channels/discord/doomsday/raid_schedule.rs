//! Random IST raid slots and the activity signals used to balance fights.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Timelike};
use rusqlite::{Connection, params};
use serenity::all::{Context, GuildId, UserId};
use sha2::{Digest, Sha256};

use super::super::super::{control, msglog, stats};

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
const IST_OFFSET: i64 = 5 * HOUR + 30 * 60;
const WINDOWS: [(i64, i64); 3] = [(12, 16), (18, 22), (22, 25)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Slot {
    /// The untrimmed window start is stable even if an event setting moves.
    pub key: i64,
    pub starts_at: i64,
    pub ends_at: i64,
}

pub(super) fn seed(conn: &Connection) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT seed FROM dd_raid_schedule WHERE id = 1",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map(|seed| seed as u64)
}

pub(super) fn raid_mins() -> i64 {
    control::number("VIZIER_DOOMSDAY_RAID_MINS", 6).clamp(1, 60) as i64
}

pub(super) fn due_slot(now: i64, start: i64, final_at: i64, guild: u64, seed: u64) -> Option<Slot> {
    let count =
        control::number("VIZIER_DOOMSDAY_RAIDS_PER_DAY", 3).min(WINDOWS.len() as u64) as usize;
    find_due_slot(now, start, final_at, guild, seed, count)
}

fn find_due_slot(
    now: i64,
    start: i64,
    final_at: i64,
    guild: u64,
    seed: u64,
    count: usize,
) -> Option<Slot> {
    if !(start..final_at).contains(&now) {
        return None;
    }
    let midnight = (now + IST_OFFSET).div_euclid(DAY) * DAY - IST_OFFSET;
    // The 22:00 window belongs to the day it starts even when it extends into
    // the next day.
    [midnight - DAY, midnight].into_iter().find_map(|day| {
        day_slots(day, start, final_at, guild, seed)
            .take(count)
            .find(|s| (s.starts_at..s.ends_at).contains(&now))
    })
}

fn day_slots(
    day: i64,
    start: i64,
    final_at: i64,
    guild: u64,
    seed: u64,
) -> impl Iterator<Item = Slot> {
    WINDOWS.into_iter().filter_map(move |(lo, hi)| {
        let key = day + lo * HOUR;
        let earliest = key.max(start);
        let ends_at = (day + hi * HOUR).min(final_at);
        if earliest >= ends_at {
            return None;
        }
        let mut hash = Sha256::new();
        for value in [seed, guild, start as u64, key as u64] {
            hash.update(value.to_le_bytes());
        }
        let mut random = [0; 8];
        random.copy_from_slice(&hash.finalize()[..8]);
        // Leave at least one tick to start. Use minute boundaries so late
        // ticks can still open the raid near the end of a window.
        let choices = ((ends_at - earliest) as u64).div_ceil(60);
        let starts_at = earliest + (u64::from_le_bytes(random) % choices) as i64 * 60;
        Some(Slot {
            key,
            starts_at,
            ends_at,
        })
    })
}

/// Distinct people who chatted or used voice in this guild in the last hour.
pub(super) fn active_count(ctx: &Context, guild: GuildId, now: i64) -> usize {
    let Some(cached) = ctx.cache.guild(guild) else {
        return 0;
    };
    let channels = cached
        .channels
        .keys()
        .chain(cached.threads.iter().map(|thread| &thread.id))
        .map(|id| id.get())
        .collect();
    let mut bots: HashSet<_> = cached
        .members
        .values()
        .filter(|m| m.user.bot)
        .map(|m| m.user.id.get())
        .collect();
    for member in cached
        .voice_states
        .values()
        .filter_map(|state| state.member.as_ref())
    {
        if member.user.bot {
            bots.insert(member.user.id.get());
        }
    }
    let afk = cached.afk_metadata.as_ref().map(|info| info.afk_channel_id);
    let mut active: HashSet<_> = cached
        .voice_states
        .iter()
        .filter(|(id, state)| {
            state.channel_id.is_some() && state.channel_id != afk && !bots.contains(&id.get())
        })
        .map(|(id, _)| id.get())
        .collect();
    drop(cached);

    if let Some(db) = stats::db() {
        let activity = stats_activity(&db.lock(), &channels, now, afk.map(|id| id.get()));
        match activity {
            Ok(activity) => {
                let older = if !activity.older_chat.is_empty()
                    && (now + IST_OFFSET).rem_euclid(HOUR) != 0
                    && msglog::enabled()
                {
                    msglog::reader().and_then(|reader| match archived_counts(&reader.conn.lock(), now - HOUR) {
                        Ok(counts) => Some(counts),
                        Err(err) => {
                            tracing::warn!(%err, "doomsday: reading raid activity timestamps failed");
                            None
                        }
                    })
                } else {
                    None
                };
                active.extend(active_users(activity, older.as_ref(), now));
            }
            Err(err) => tracing::warn!(%err, "doomsday: reading raid activity failed"),
        }
    }
    active.retain(|&id| {
        id != 0
            && !bots.contains(&id)
            && !ctx.cache.user(UserId::new(id)).is_some_and(|user| user.bot)
    });
    active.len()
}

#[derive(Default)]
struct Activity {
    recent: HashSet<u64>,
    older_chat: Vec<((u64, u64), i64)>,
}

type ArchiveCounts = HashMap<(u64, u64), (i64, i64)>;

fn active_users(mut activity: Activity, older: Option<&ArchiveCounts>, now: i64) -> HashSet<u64> {
    activity
        .recent
        .extend(
            activity
                .older_chat
                .into_iter()
                .filter_map(|((user, channel), count)| {
                    let too_old = older
                        .and_then(|rows| rows.get(&(user, channel)))
                        .is_some_and(|&(logged, latest)| {
                            logged >= count && latest < (now - HOUR) * 1000
                        });
                    (!too_old).then_some(user)
                }),
        );
    activity.recent
}

fn stats_activity(
    conn: &Connection,
    channels: &HashSet<u64>,
    now: i64,
    afk: Option<u64>,
) -> rusqlite::Result<Activity> {
    let mut activity = Activity::default();
    let Some(current) = DateTime::from_timestamp(now, 0) else {
        return Ok(activity);
    };
    let Some(previous) = DateTime::from_timestamp(now - HOUR, 0) else {
        return Ok(activity);
    };
    let current = current.with_timezone(&stats::ist());
    let previous = previous.with_timezone(&stats::ist());
    let mut chat = conn.prepare(
        "SELECT user_id, channel_id, count, hour
         FROM msg_counts
         WHERE (day = ?1 AND hour = ?2) OR (day = ?3 AND hour = ?4)",
    )?;
    let mut rows = chat.query(params![
        current.format("%Y-%m-%d").to_string(),
        current.hour(),
        previous.format("%Y-%m-%d").to_string(),
        previous.hour(),
    ])?;
    while let Some(row) = rows.next()? {
        let user = row.get::<_, i64>(0)? as u64;
        let channel = row.get::<_, i64>(1)? as u64;
        if channels.contains(&channel) {
            if row.get::<_, u32>(3)? == current.hour() {
                activity.recent.insert(user);
            } else {
                activity.older_chat.push(((user, channel), row.get(2)?));
            }
        }
    }

    let mut voice =
        conn.prepare("SELECT user_id, channel_id FROM voice_events WHERE ts >= ?1 AND ts <= ?2")?;
    let mut rows = voice.query(params![now - HOUR, now])?;
    while let Some(row) = rows.next()? {
        let channel = row.get::<_, i64>(1)? as u64;
        if Some(channel) != afk && channels.contains(&channel) {
            activity.recent.insert(row.get::<_, i64>(0)? as u64);
        }
    }
    Ok(activity)
}

/// The stats database counts chat in hourly buckets. When the message archive
/// covers a whole bucket for a user and room, its timestamps let us rule out
/// activity from before the hour cutoff. Keep the stats estimate for gaps.
fn archived_counts(conn: &Connection, cutoff: i64) -> rusqlite::Result<ArchiveCounts> {
    let start = (cutoff + IST_OFFSET).div_euclid(HOUR) * HOUR - IST_OFFSET;
    let mut query = conn.prepare(
        "SELECT author_id, channel_id, COUNT(*), MAX(created_ts) FROM recent
         WHERE created_ts >= ?1 AND created_ts < ?2 GROUP BY author_id, channel_id",
    )?;
    let rows = query.query_map(params![start * 1000, (start + HOUR) * 1000], |row| {
        Ok((
            (row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64),
            (row.get(2)?, row.get(3)?),
        ))
    })?;
    rows.collect()
}

pub(super) fn power_boost(ctx: &Context, guild: GuildId, user: UserId, now: i64) -> bool {
    let Some(cached) = ctx.cache.guild(guild) else {
        return false;
    };
    if cached
        .voice_states
        .get(&user)
        .is_some_and(|state| state.channel_id.is_some())
    {
        return true;
    }
    if !msglog::enabled() {
        return false;
    }
    let channels = cached
        .channels
        .keys()
        .chain(cached.threads.iter().map(|thread| &thread.id))
        .map(|id| id.get())
        .collect();
    drop(cached);
    let Some(reader) = msglog::reader() else {
        return false;
    };
    match recent_chat(&reader.conn.lock(), &channels, user.get(), now) {
        Ok(recent) => recent,
        Err(err) => {
            tracing::warn!(%err, "doomsday: reading recent chat for raid failed");
            false
        }
    }
}

fn recent_chat(
    conn: &Connection,
    channels: &HashSet<u64>,
    user: u64,
    now: i64,
) -> rusqlite::Result<bool> {
    let (since, until) = ((now - 10 * 60) * 1000, (now + 1) * 1000);
    let mut query = conn.prepare(
        "SELECT channel_id, parent_id FROM recent
         WHERE author_id = ?1 AND message_id >= ?2 AND message_id < ?3",
    )?;
    let mut rows = query.query(params![
        user as i64,
        msglog::first_id_at(since) as i64,
        msglog::first_id_at(until) as i64
    ])?;
    while let Some(row) = rows.next()? {
        if channels.contains(&(row.get::<_, i64>(0)? as u64))
            || row
                .get::<_, Option<i64>>(1)?
                .is_some_and(|id| channels.contains(&(id as u64)))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::{doomsday, month};

    fn ist(raw: &str) -> i64 {
        month::parse_ist(raw).unwrap()
    }

    #[test]
    fn raid_schedule_random_seed_survives_schema_reinitialization() {
        let db = doomsday::memory();
        let original = seed(&db).unwrap();
        doomsday::init(&db).unwrap();
        assert_eq!(seed(&db).unwrap(), original);
    }

    #[test]
    fn raid_slots_stay_in_their_windows_and_catch_up_after_midnight() {
        let day = ist("2026-12-15 00:00");
        let start = day - DAY;
        let final_at = day + 2 * DAY;
        let slots: Vec<_> = day_slots(day, start, final_at, 17, 123).collect();
        assert_eq!(slots.len(), 3);
        for (slot, (lo, hi)) in slots.iter().zip(WINDOWS) {
            assert_eq!(slot.key, day + lo * HOUR);
            assert_eq!(slot.ends_at, day + hi * HOUR);
            assert!((slot.key..slot.ends_at).contains(&slot.starts_at));
            assert_eq!(
                find_due_slot(slot.starts_at, start, final_at, 17, 123, 3),
                Some(*slot)
            );
        }
        let late = slots[2];
        assert_eq!(
            find_due_slot(late.ends_at - 1, start, final_at, 17, 123, 3),
            Some(late)
        );
        assert_eq!(
            find_due_slot(late.ends_at, start, final_at, 17, 123, 3),
            None
        );
        assert_eq!(
            find_due_slot(late.starts_at, start, final_at, 17, 123, 2),
            None
        );
        assert_eq!(
            find_due_slot(slots[0].starts_at, start, final_at, 17, 123, 0),
            None
        );
    }

    #[test]
    fn raid_windows_clip_to_the_event_and_daily_limit_uses_available_slots() {
        let day = ist("2026-12-12 00:00");
        let start = day + 20 * HOUR;
        let final_at = day + 23 * HOUR;
        let slots: Vec<_> = day_slots(day, start, final_at, 17, 123).collect();
        assert_eq!(slots.len(), 2);
        assert!((start..day + 22 * HOUR).contains(&slots[0].starts_at));
        assert_eq!(slots[1].ends_at, final_at);
        assert_eq!(find_due_slot(start - 1, start, final_at, 17, 123, 3), None);
        assert_eq!(
            find_due_slot(slots[0].starts_at, start, final_at, 17, 123, 1),
            Some(slots[0])
        );
        assert_eq!(
            find_due_slot(slots[1].starts_at, start, final_at, 17, 123, 1),
            None
        );
        assert_eq!(find_due_slot(final_at, start, final_at, 17, 123, 3), None);
    }

    #[test]
    fn raid_activity_deduplicates_chat_and_voice_and_scopes_them_to_the_guild() {
        let db = doomsday::memory();
        db.execute_batch(
            "CREATE TABLE msg_counts (user_id INTEGER, channel_id INTEGER, day TEXT, hour INTEGER, count INTEGER);
             INSERT INTO msg_counts VALUES (1, 11, '2026-12-14', 23, 2),
                (2, 11, '2026-12-14', 23, 1), (3, 11, '2026-12-15', 0, 1),
                (4, 99, '2026-12-15', 0, 1), (5, 11, '2026-12-14', 22, 1);
             CREATE TABLE voice_events (user_id INTEGER, channel_id INTEGER, ts INTEGER);",
        ).unwrap();
        let now = ist("2026-12-15 00:35");
        for (user, channel, ts) in [
            (3, 12, now),
            (6, 12, now - HOUR),
            (7, 99, now),
            (8, 13, now),
            (9, 12, now - HOUR - 1),
        ] {
            db.execute(
                "INSERT INTO voice_events VALUES (?1, ?2, ?3)",
                params![user, channel, ts],
            )
            .unwrap();
        }
        let older = HashMap::from([
            ((1, 11), (2, (now - HOUR - 1) * 1000)), // Both counted messages are too old.
            ((2, 11), (0, (now - HOUR - 1) * 1000)), // Incomplete archive: keep the stats row.
        ]);
        let activity = stats_activity(&db, &HashSet::from([11, 12, 13]), now, Some(13)).unwrap();
        assert_eq!(
            active_users(activity, Some(&older), now),
            HashSet::from([2, 3, 6])
        );
    }

    #[test]
    fn raid_power_move_chat_uses_ten_minutes_and_the_guilds_rooms() {
        let db = doomsday::memory();
        db.execute_batch("CREATE TABLE recent (message_id INTEGER PRIMARY KEY, author_id INTEGER, channel_id INTEGER, parent_id INTEGER, created_ts INTEGER);").unwrap();
        let now = ist("2026-12-15 00:05");
        let since = now - 600;
        for (i, (user, channel, parent, ts)) in [
            (1, 10, None, since),
            (2, 10, None, since - 1),
            (3, 99, None, now),
            (4, 98, Some(10), now),
            (5, 10, None, now + 1),
        ]
        .into_iter()
        .enumerate()
        {
            let created = ts * 1000;
            db.execute(
                "INSERT INTO recent VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    msglog::first_id_at(created) as i64 + i as i64,
                    user,
                    channel,
                    parent,
                    created
                ],
            )
            .unwrap();
        }
        let rooms = HashSet::from([10]);
        for (user, expected) in [(1, true), (2, false), (3, false), (4, true), (5, false)] {
            assert_eq!(recent_chat(&db, &rooms, user, now).unwrap(), expected);
        }
    }
}
