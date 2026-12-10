//! Read and aggregate counts from the Discord runtime stores.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use chrono::{Datelike, NaiveDate};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use super::super::left;
use crate::channels::discord::{ALIAS_KEY, JoinLog, house, points, resolve_alias};

const DAY_SECS: i64 = 86_400;
const IST_OFFSET: i64 = 19_800;
const SESSION_CAP: i64 = 6 * 3600;

/// India calendar days, expressed as days since 1970-01-01.
pub(super) type Day = i32;

pub(super) fn today(ts: i64) -> Day {
    ts.saturating_add(IST_OFFSET).div_euclid(DAY_SECS) as Day
}

fn start_of_day(day: Day) -> i64 {
    i64::from(day) * DAY_SECS - IST_OFFSET
}

fn date(day: Day) -> Option<NaiveDate> {
    chrono::DateTime::from_timestamp(i64::from(day) * DAY_SECS, 0).map(|at| at.date_naive())
}

pub(super) fn day_label(day: Day) -> String {
    date(day).map(|date| date.to_string()).unwrap_or_default()
}

fn parse_day(label: &str) -> Option<Day> {
    points::ist_day_start(label).map(today)
}

pub(super) fn first_of_month(day: Day) -> Day {
    date(day).map_or(day, |date| day - date.day0() as Day)
}

/// Monday is zero.
pub(super) fn weekday(day: Day) -> usize {
    (day + 3).rem_euclid(7) as usize
}

pub(super) fn week_start(day: Day) -> Day {
    day - weekday(day) as Day
}

/// The inclusive first day of a period ending on the given day.
pub(super) fn recent_start(day: Day, days: Day) -> Day {
    day - (days - 1)
}

#[derive(Default)]
pub(super) struct MessageDay {
    /// Includes unnamed channels.
    pub(super) hours: [u64; 24],
    pub(super) channels: HashMap<usize, [u64; 24]>,
}

#[derive(Default)]
pub(super) struct PairDay {
    pub(super) voice: u64,
    /// Each value records how many times the corresponding member acted.
    /// Index 0 is the first member of the sorted pair.
    pub(super) replies: [u64; 2],
    pub(super) mentions: [u64; 2],
}

type PersonDays<T> = HashMap<u64, BTreeMap<Day, T>>;
type PairDays = HashMap<(u64, u64), BTreeMap<Day, PairDay>>;

#[derive(Default)]
pub(super) struct Data {
    pub(super) messages: PersonDays<MessageDay>,
    /// Voice durations are in seconds.
    pub(super) voice: PersonDays<u64>,
    pub(super) pairs: PairDays,
    pub(super) points: PersonDays<i64>,
    pub(super) houses: HashMap<u64, &'static str>,
    pub(super) standings: HashMap<&'static str, i64>,
    pub(super) sources: HashMap<&'static str, i64>,
    /// Join and leave counts, respectively.
    pub(super) members: BTreeMap<Day, [u64; 2]>,
}

impl Data {
    pub(super) fn read(
        workspace: &str,
        now: i64,
        hidden: &HashSet<u64>,
        public_channels: &HashMap<u64, usize>,
    ) -> rusqlite::Result<Self> {
        let path = crate::utils::build_path(workspace, &[".runtime"]);
        let mut data = Self::default();
        if let Some(db) = readonly(&path, "stats.db")? {
            data.read_messages(&db, today(now), hidden, public_channels)?;
            data.read_voice(&db, now, hidden)?;
        }
        if let Some(db) = readonly(&path, "insights.db")? {
            data.read_interactions(&db, now, hidden)?;
        }
        if let Some(db) = readonly(&path, "invites.db")? {
            data.read_joins(&db, now, hidden)?;
        }
        if let Some(db) = readonly(&path, "house.db")? {
            data.read_points(&db, now, hidden)?;
        }
        Ok(data)
    }

    fn read_messages(
        &mut self,
        db: &Connection,
        through: Day,
        hidden: &HashSet<u64>,
        public_channels: &HashMap<u64, usize>,
    ) -> rusqlite::Result<()> {
        let mut stmt = db.prepare(
            "SELECT user_id, channel_id, day, hour, count FROM msg_counts
             WHERE day <= ?1 AND hour BETWEEN 0 AND 23 AND count > 0",
        )?;
        let mut rows = stmt.query(params![day_label(through)])?;
        let mut dates = HashMap::new();
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if user == 0 || hidden.contains(&user) {
                continue;
            }
            let Ok(label) = row.get_ref(2)?.as_str() else {
                continue;
            };
            let day = match dates.get(label) {
                Some(&cached) => cached,
                None => *dates
                    .entry(label.to_owned())
                    .or_insert_with(|| parse_day(label)),
            };
            let Some(day) = day else {
                continue;
            };
            let hour = row.get::<_, i64>(3)? as usize;
            let count = row.get::<_, i64>(4)? as u64;
            let values = self
                .messages
                .entry(user)
                .or_default()
                .entry(day)
                .or_default();
            values.hours[hour] += count;
            if let Some(&channel) = public_channels.get(&(row.get::<_, i64>(1)? as u64)) {
                values.channels.entry(channel).or_default()[hour] += count;
            }
        }
        Ok(())
    }

    fn read_voice(
        &mut self,
        db: &Connection,
        now: i64,
        hidden: &HashSet<u64>,
    ) -> rusqlite::Result<()> {
        let mut stmt = db.prepare(
            "SELECT user_id, channel_id, ts, action FROM voice_events WHERE ts <= ?1
             ORDER BY user_id, ts, msg_id",
        )?;
        let mut rows = stmt.query(params![now])?;
        let mut builder = SessionBuilder::default();
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if user == 0 || hidden.contains(&user) {
                continue;
            }
            let action = match row.get::<_, String>(3)?.as_str() {
                "joined" | "switched" => Action::Enter,
                "left" => Action::Leave,
                _ => continue,
            };
            builder.add(user, row.get::<_, i64>(1)? as u64, row.get(2)?, action, now);
        }
        let mut sessions = builder.finish(now);
        for session in &sessions {
            let days = self.voice.entry(session.user).or_default();
            split_days(session.start, session.end, |day, secs| {
                *days.entry(day).or_default() += secs
            });
        }
        add_overlaps(&mut sessions, &mut self.pairs);
        Ok(())
    }

    fn read_interactions(
        &mut self,
        db: &Connection,
        now: i64,
        hidden: &HashSet<u64>,
    ) -> rusqlite::Result<()> {
        let mut stmt = db.prepare(
            "SELECT from_user, to_user, kind, (ts + ?1) / ?2 AS india_day, COUNT(*)
             FROM interactions WHERE ts <= ?3 AND ts >= 0 AND from_user <> to_user
               AND kind IN ('reply', 'mention')
             GROUP BY from_user, to_user, kind, india_day",
        )?;
        let mut rows = stmt.query(params![IST_OFFSET, DAY_SECS, now])?;
        while let Some(row) = rows.next()? {
            let from = row.get::<_, i64>(0)? as u64;
            let to = row.get::<_, i64>(1)? as u64;
            if from == 0 || to == 0 || hidden.contains(&from) || hidden.contains(&to) {
                continue;
            }
            let (key, direction) = if from < to {
                ((from, to), 0)
            } else {
                ((to, from), 1)
            };
            let values = self
                .pairs
                .entry(key)
                .or_default()
                .entry(row.get(3)?)
                .or_default();
            let counts = match row.get::<_, String>(2)?.as_str() {
                "reply" => &mut values.replies,
                _ => &mut values.mentions,
            };
            counts[direction] += row.get::<_, i64>(4)? as u64;
        }
        Ok(())
    }

    fn read_joins(
        &mut self,
        db: &Connection,
        now: i64,
        hidden: &HashSet<u64>,
    ) -> rusqlite::Result<()> {
        let mut stmt = db.prepare(
            "SELECT member_id, joined_ts FROM joins WHERE joined_ts <= ?1 AND joined_ts > 0",
        )?;
        let mut rows = stmt.query(params![now])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if user != 0 && !hidden.contains(&user) {
                self.members.entry(today(row.get(1)?)).or_default()[0] += 1;
            }
        }
        Ok(())
    }

    pub(super) fn read_sqlite_leaves(
        &mut self,
        workspace: &str,
        now: i64,
        hidden: &HashSet<u64>,
    ) -> rusqlite::Result<()> {
        let path = crate::utils::build_path(workspace, &[".runtime"]);
        if let Some(db) = readonly(&path, "vizier.db")? {
            self.read_leave_state(&db, now, hidden)?;
        }
        Ok(())
    }

    fn read_leave_state(
        &mut self,
        db: &Connection,
        now: i64,
        hidden: &HashSet<u64>,
    ) -> rusqlite::Result<()> {
        let aliases: Option<String> = db
            .query_row(
                "SELECT value FROM state WHERE key = ?1",
                [ALIAS_KEY],
                |row| row.get(0),
            )
            .optional()?;
        let aliases: HashMap<u64, u64> = aliases
            .as_deref()
            .and_then(|raw| serde_json::from_str::<HashMap<String, String>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(from, to)| Some((from.parse().ok()?, to.parse().ok()?)))
            .collect();

        // GLOB treats the two underscores as literal characters.
        let mut stmt = db.prepare("SELECT key, value FROM state WHERE key GLOB 'joinlog__*'")?;
        let mut rows = stmt.query([])?;
        let mut latest = HashMap::<u64, i64>::new();
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let Some(user) = key
                .strip_prefix("joinlog__")
                .and_then(|raw| raw.parse().ok())
            else {
                continue;
            };
            let owner = resolve_alias(&aliases, user);
            if user == 0 || owner == 0 || hidden.contains(&user) || hidden.contains(&owner) {
                continue;
            }
            let raw: String = row.get(1)?;
            if let Ok(log) = serde_json::from_str::<JoinLog>(&raw)
                && log.leaves != 0
                && let Some(at) = log.last_leave.as_deref().and_then(left::moment)
                && at <= now
            {
                latest
                    .entry(owner)
                    .and_modify(|last| *last = (*last).max(at))
                    .or_insert(at);
            }
        }
        for at in latest.into_values() {
            self.members.entry(today(at)).or_default()[1] += 1;
        }
        Ok(())
    }

    /// The panel join log retains each account's most recent leave, including
    /// people who later rejoined. It has no timestamp for earlier leaves.
    pub(super) fn add_leaves(&mut self, logs: &[left::JoinRow], now: i64, hidden: &HashSet<u64>) {
        for row in logs {
            if row.leaves != 0
                && !hidden.contains(&row.id)
                && let Some(at) = row.last_leave.as_deref().and_then(left::moment)
                && at <= now
            {
                self.members.entry(today(at)).or_default()[1] += 1;
            }
        }
    }

    fn read_points(
        &mut self,
        db: &Connection,
        now: i64,
        hidden: &HashSet<u64>,
    ) -> rusqlite::Result<()> {
        self.standings = house::HOUSES.iter().map(|house| (house.key, 0)).collect();
        let mut stmt = db.prepare("SELECT user_id, house FROM members")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if !hidden.contains(&user)
                && let Some(house) = house::house(&row.get::<_, String>(1)?)
            {
                self.houses.insert(user, house.key);
            }
        }

        let month = first_of_month(today(now));
        let standings_from = if crate::channels::discord::house_cup::running() {
            month
        } else {
            points::last_played_month(db).map(today).unwrap_or(month)
        };
        let mut stmt =
            db.prepare("SELECT user_id, day, house, source, points FROM ledger WHERE ts <= ?1")?;
        let mut rows = stmt.query(params![now])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, Option<i64>>(0)?.map(|user| user as u64);
            if user.is_some_and(|user| user == 0 || hidden.contains(&user)) {
                continue;
            }
            let Some(day) = parse_day(&row.get::<_, String>(1)?) else {
                continue;
            };
            let count = row.get::<_, i64>(4)?;
            if let Some(user) = user {
                *self.points.entry(user).or_default().entry(day).or_default() += count;
            }
            if day >= month
                && let Some(source) = points::Source::from_key(&row.get::<_, String>(3)?)
                && !matches!(
                    source,
                    points::Source::Chat
                        | points::Source::Voice
                        | points::Source::Mod
                        | points::Source::Weekly
                )
            {
                *self.sources.entry(source.label()).or_default() += count;
            }
            if day >= standings_from {
                // The ledger reassigns a person's points to their current house.
                // Direct awards to a house keep the house stamped on the award.
                let house = match user {
                    Some(user) => self.houses.get(&user).copied(),
                    None => house::house(&row.get::<_, String>(2)?).map(|house| house.key),
                };
                if let Some(total) = house.and_then(|house| self.standings.get_mut(house)) {
                    *total += count;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn readonly(path: &Path, name: &str) -> rusqlite::Result<Option<Connection>> {
    let file = path.join(name);
    if !file.exists() {
        return Ok(None);
    }
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(Some(db))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Session {
    user: u64,
    room: u64,
    start: i64,
    end: i64,
}

enum Action {
    Enter,
    Leave,
}

#[derive(Default)]
struct SessionBuilder {
    open: Option<(u64, u64, i64)>,
    sessions: Vec<Session>,
}

impl SessionBuilder {
    /// A join or switch opens the destination room. Every event closes the
    /// prior room, even if several events have the same timestamp.
    fn add(&mut self, user: u64, room: u64, ts: i64, action: Action, now: i64) {
        if let Some((last, _, _)) = self.open {
            self.close(if user == last { ts } else { now });
        }
        if matches!(action, Action::Enter) {
            self.open = Some((user, room, ts));
        }
    }

    fn close(&mut self, until: i64) {
        if let Some((user, room, start)) = self.open.take() {
            let end = until.min(start.saturating_add(SESSION_CAP));
            if start < end {
                self.sessions.push(Session {
                    user,
                    room,
                    start,
                    end,
                });
            }
        }
    }

    fn finish(mut self, now: i64) -> Vec<Session> {
        self.close(now);
        self.sessions
    }
}

fn split_days(mut start: i64, end: i64, mut add: impl FnMut(Day, u64)) {
    while start < end {
        let day = today(start);
        let edge = end.min(start_of_day(day + 1));
        add(day, (edge - start) as u64);
        start = edge;
    }
}

/// Sweep rooms in start-time order. Only sessions that could overlap the
/// current one remain active, regardless of how much history the room has.
fn add_overlaps(sessions: &mut [Session], pairs: &mut PairDays) {
    sessions.sort_unstable_by_key(|s| (s.room, s.start));
    let mut room = None;
    let mut active: Vec<Session> = Vec::new();
    for &session in sessions.iter() {
        if room != Some(session.room) {
            room = Some(session.room);
            active.clear();
        }
        active.retain(|other| other.end > session.start);
        for other in active.iter().filter(|other| other.user != session.user) {
            let key = (session.user.min(other.user), session.user.max(other.user));
            let days = pairs.entry(key).or_default();
            split_days(session.start, session.end.min(other.end), |day, secs| {
                days.entry(day).or_default().voice += secs;
            });
        }
        active.push(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_voice_switches_and_time_caps() {
        let mut builder = SessionBuilder::default();
        let now = 2 * DAY_SECS;
        builder.add(1, 14, 5, Action::Leave, now);
        builder.add(1, 14, 10, Action::Enter, now);
        builder.add(1, 15, 40, Action::Enter, now);
        builder.add(1, 15, DAY_SECS, Action::Leave, now);
        builder.add(2, 14, 10, Action::Enter, now);
        builder.add(3, 16, now - 20, Action::Enter, now);
        assert_eq!(
            builder.finish(now),
            [
                Session {
                    user: 1,
                    room: 14,
                    start: 10,
                    end: 40
                },
                Session {
                    user: 1,
                    room: 15,
                    start: 40,
                    end: 40 + SESSION_CAP
                },
                Session {
                    user: 2,
                    room: 14,
                    start: 10,
                    end: 10 + SESSION_CAP
                },
                Session {
                    user: 3,
                    room: 16,
                    start: now - 20,
                    end: now
                },
            ],
        );
    }

    #[test]
    fn stats_voice_overlap_splits_india_midnight_and_requires_same_room() {
        let midnight = start_of_day(20_630);
        let mut sessions = [
            Session {
                user: 8,
                room: 3,
                start: midnight - 90,
                end: midnight + 120,
            },
            Session {
                user: 7,
                room: 3,
                start: midnight - 150,
                end: midnight + 60,
            },
            Session {
                user: 1,
                room: 4,
                start: midnight - 90,
                end: midnight + 120,
            },
            Session {
                user: 5,
                room: 3,
                start: midnight + 120,
                end: midnight + 150,
            },
        ];
        let mut pairs = HashMap::new();
        add_overlaps(&mut sessions, &mut pairs);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[&(7, 8)][&20_629].voice, 90);
        assert_eq!(pairs[&(7, 8)][&20_630].voice, 60);
    }

    #[test]
    fn stats_periods_use_india_days() {
        let at = |label: &str| {
            chrono::DateTime::parse_from_rfc3339(label)
                .unwrap()
                .timestamp()
        };
        let end = today(at("2026-06-30T18:30:00Z"));
        assert_eq!(day_label(end), "2026-07-01");
        assert_eq!(day_label(today(at("2026-06-30T18:29:59Z"))), "2026-06-30");
        assert_eq!(day_label(first_of_month(end)), "2026-07-01");
        assert_eq!(day_label(first_of_month(end - 1)), "2026-06-01");
        assert_eq!(day_label(recent_start(end, 1)), "2026-07-01");
        assert_eq!(day_label(recent_start(end, 7)), "2026-06-25");
        assert_eq!(day_label(recent_start(end, 30)), "2026-06-02");
        assert_eq!(day_label(week_start(end)), "2026-06-29");
        assert_eq!(weekday(end), 2);
    }

    #[test]
    fn stats_sqlite_leaves_fold_aliases_and_skip_hidden_accounts() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
               INSERT INTO state VALUES ('joinlog_aliases', '{"1":"2","3":"4","5":"6"}'),
                 ('joinlog__1', '{"leaves":1,"last_leave":"2026-06-30T12:00:00Z"}'),
                 ('joinlog__2', '{"leaves":2,"last_leave":"2026-07-01T12:00:00Z","last_join":"2026-07-02T12:00:00Z"}'),
                 ('joinlog__3', '{"leaves":1,"last_leave":"2026-07-01T12:00:00Z"}'),
                 ('joinlog__6', '{"leaves":1,"last_leave":"2026-07-01T12:00:00Z"}'),
                 ('joinlog__5', '{"leaves":1,"last_leave":"2026-07-02T12:00:00Z"}'),
                 ('joinlogAB7', '{"leaves":1,"last_leave":"2026-07-01T12:00:00Z"}');"#,
        ).unwrap();
        let mut data = Data::default();
        let now = left::moment("2026-07-03T12:00:00Z").unwrap();
        data.read_leave_state(&db, now, &HashSet::from([4, 5]))
            .unwrap();
        assert_eq!(data.members, BTreeMap::from([(today(now) - 2, [0, 2])]));
    }

    #[test]
    fn stats_reads_counts_and_filters_hidden_people() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE msg_counts (user_id, channel_id, day, hour, count);
             INSERT INTO msg_counts VALUES (2, 11, '2026-07-01', 4, 6),
                 (2, 12, '2026-07-01', 4, 3), (4, 11, '2026-07-01', 4, 9);
             CREATE TABLE interactions (from_user, to_user, kind, ts);
             INSERT INTO interactions VALUES (2, 3, 'reply', 1782844200),
                 (3, 2, 'reply', 1782844210), (3, 2, 'mention', 1782844220),
                 (2, 4, 'reply', 1782844230);",
        )
        .unwrap();
        let mut data = Data::default();
        let now = 1_782_850_000;
        let day = today(now);
        let hidden = HashSet::from([4]);
        data.read_messages(&db, day, &hidden, &HashMap::from([(11, 0)]))
            .unwrap();
        data.read_interactions(&db, now, &hidden).unwrap();
        assert_eq!(data.messages.len(), 1);
        assert_eq!(data.messages[&2][&day].hours[4], 9);
        assert_eq!(data.messages[&2][&day].channels.len(), 1);
        assert_eq!(data.messages[&2][&day].channels[&0][4], 6);
        assert_eq!(data.pairs.len(), 1);
        let pair = &data.pairs[&(2, 3)][&day];
        assert_eq!(pair.replies, [1, 1]);
        assert_eq!(pair.mentions, [0, 1]);
    }
}
