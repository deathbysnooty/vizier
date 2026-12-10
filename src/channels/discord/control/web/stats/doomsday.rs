//! Public projection of the event's read-only snapshot.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use rusqlite::{Connection, Error, Result};
use serde::Serialize;

use super::data::{self, Day};
use super::snapshot::Person;
use crate::channels::discord::doomsday::{self, Stone, Team, team};

const DB_NAME: &str = "doomsday.db";

fn runtime(workspace: &str) -> PathBuf {
    crate::utils::build_path(workspace, &[".runtime"])
}

pub(super) fn available(workspace: &str) -> Option<Range<i64>> {
    (doomsday::enabled() && runtime(workspace).join(DB_NAME).is_file())
        .then(|| doomsday::starts_at()..doomsday::ends_at())
}

#[derive(Serialize)]
pub(super) struct Event<'a> {
    teams: Vec<Standing>,
    days: Vec<Daily>,
    stones: Vec<Holder<'a>>,
    raids: Vec<Raid>,
    channels: Vec<String>,
    leaders: Vec<Leader<'a>>,
}

#[derive(Serialize)]
struct Standing {
    key: &'static str,
    name: &'static str,
    color: String,
    score: i64,
}

#[derive(Serialize)]
struct Daily {
    day: String,
    scores: BTreeMap<&'static str, i64>,
}

#[derive(Serialize)]
struct Holder<'a> {
    name: &'static str,
    color: String,
    holder: Option<&'a str>,
}

#[derive(Serialize)]
struct Raid {
    time: i64,
    won: bool,
    damage: i64,
    hitters: i64,
    #[serde(rename = "final")]
    final_battle: bool,
}

#[derive(Serialize)]
struct Leader<'a> {
    handle: &'a str,
    team: Option<&'static str>,
    score: i64,
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Optional tables may not have been initialized yet during the event rollout.
fn optional_table<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Error::SqliteFailure(_, Some(message))) if message.starts_with("no such table: ") => {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

#[derive(Default)]
struct Scores {
    days: BTreeMap<Day, BTreeMap<Team, i64>>,
    members: HashMap<u64, i64>,
}

impl Scores {
    fn read(conn: &Connection, now: i64, hidden: &HashSet<u64>) -> Result<Self> {
        let mut out = Self::default();
        let Some(mut stmt) = optional_table(
            conn.prepare("SELECT user_id, team, ts, amount FROM dd_score WHERE ts <= ?1"),
        )?
        else {
            return Ok(out);
        };
        let mut rows = stmt.query([now])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if user == 0 || hidden.contains(&user) {
                continue;
            }
            let Some(team) = Team::from_key(&row.get::<_, String>(1)?) else {
                continue;
            };
            let day = data::today(row.get(2)?);
            let score: i64 = row.get(3)?;
            *out.days.entry(day).or_default().entry(team).or_default() += score;
            *out.members.entry(user).or_default() += score;
        }
        Ok(out)
    }

    fn standings(&self, window: Range<i64>, now: i64) -> (Vec<Standing>, Vec<Daily>) {
        let mut total: BTreeMap<_, i64> =
            Team::ALL.into_iter().map(|team| (team.key(), 0)).collect();
        let mut first = data::today(window.start);
        let mut last = data::today(now.min(window.end.saturating_sub(1)));
        if let Some((&day, _)) = self.days.first_key_value() {
            first = first.min(day);
        }
        if let Some((&day, _)) = self.days.last_key_value() {
            last = last.max(day);
        }
        let days = (first..=last)
            .map(|day| {
                if let Some(scores) = self.days.get(&day) {
                    for (&team, score) in scores {
                        *total.entry(team.key()).or_default() += score;
                    }
                }
                Daily {
                    day: data::day_label(day),
                    scores: total.clone(),
                }
            })
            .collect();
        let mut standings: Vec<_> = Team::ALL
            .into_iter()
            .map(|team| Standing {
                key: team.key(),
                name: team.name(),
                color: hex(team.rgb()),
                score: total[team.key()],
            })
            .collect();
        standings.sort_by_key(|team| Reverse(team.score));
        (standings, days)
    }

    fn leaders<'a>(
        &self,
        conn: &Connection,
        people: &'a BTreeMap<u64, Person>,
    ) -> Result<Vec<Leader<'a>>> {
        let mut board: Vec<_> = self
            .members
            .iter()
            .filter_map(|(&user, &total)| Some((user, people.get(&user)?.handle.as_str(), total)))
            .collect();
        board.sort_unstable_by_key(|&(_, handle, score)| (Reverse(score), handle));
        board
            .into_iter()
            .take(25)
            .map(|(user, handle, score)| {
                let team = optional_table(team::of(conn, user))?
                    .flatten()
                    .map(Team::key);
                Ok(Leader {
                    handle,
                    team,
                    score,
                })
            })
            .collect()
    }
}

fn stone_holders<'a>(
    conn: &Connection,
    people: &'a BTreeMap<u64, Person>,
) -> Result<Vec<Holder<'a>>> {
    let mut holders = BTreeMap::new();
    if let Some(mut stmt) =
        optional_table(conn.prepare("SELECT stone, holder FROM dd_stone_holding"))?
    {
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(stone) = Stone::from_key(row.get_ref(0)?.as_str()?) {
                holders.insert(stone, row.get::<_, i64>(1)? as u64);
            }
        }
    }
    Ok(Stone::ALL
        .into_iter()
        .map(|stone| Holder {
            name: stone.name(),
            color: hex(stone.rgb()),
            holder: holders
                .get(&stone)
                .and_then(|user| people.get(user))
                .map(|person| person.handle.as_str()),
        })
        .collect())
}

fn held_channels(conn: &Connection, public: &[(u64, String)]) -> Result<Vec<String>> {
    let Some(mut stmt) = optional_table(
        conn.prepare("SELECT channel_id FROM dd_raid_takeovers WHERE state = 'held'"),
    )?
    else {
        return Ok(Vec::new());
    };
    let taken: HashSet<_> = stmt
        .query_map([], |row| Ok(row.get::<_, i64>(0)? as u64))?
        .collect::<Result<_>>()?;
    let mut channels: Vec<_> = public
        .iter()
        .filter(|(id, _)| taken.contains(id))
        .map(|(_, name)| super::label(name))
        .filter(|name| !name.is_empty())
        .collect();
    channels.sort_unstable();
    Ok(channels)
}

fn raids(conn: &Connection, now: i64, hidden: &HashSet<u64>) -> Result<Vec<Raid>> {
    let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT id, finished_at, state = 'won', final_battle
         FROM dd_raids WHERE state IN ('won', 'lost') AND finished_at <= ?1
         ORDER BY finished_at DESC, id DESC",
    ))?
    else {
        return Ok(Vec::new());
    };
    let mut hits = HashMap::<i64, (i64, i64)>::new();
    if let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT raid_id, user_id, damage FROM dd_raid_hitters JOIN dd_raids
         ON dd_raids.id = dd_raid_hitters.raid_id
         WHERE state IN ('won', 'lost') AND finished_at <= ?1",
    ))? {
        let mut rows = stmt.query([now])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(1)? as u64;
            if user != 0 && !hidden.contains(&user) {
                let (damage, hitters) = hits.entry(row.get(0)?).or_default();
                *damage += row.get::<_, i64>(2)?;
                *hitters += 1;
            }
        }
    }
    stmt.query_map([now], |row| {
        let (damage, hitters) = hits.remove(&row.get(0)?).unwrap_or_default();
        Ok(Raid {
            time: row.get(1)?,
            won: row.get(2)?,
            final_battle: row.get(3)?,
            damage,
            hitters,
        })
    })?
    .collect()
}

pub(super) fn read<'a>(
    workspace: &str,
    window: Range<i64>,
    now: i64,
    hidden: &HashSet<u64>,
    people: &'a BTreeMap<u64, Person>,
    public: &[(u64, String)],
) -> Result<Option<Event<'a>>> {
    let Some(mut conn) = data::readonly(&runtime(workspace), DB_NAME)? else {
        return Ok(None);
    };
    let tx = conn.transaction()?;
    let scores = Scores::read(&tx, now, hidden)?;
    let (teams, days) = scores.standings(window, now);
    let event = Event {
        teams,
        days,
        stones: stone_holders(&tx, people)?,
        raids: raids(&tx, now, hidden)?,
        channels: held_channels(&tx, public)?,
        leaders: scores.leaders(&tx, people)?,
    };
    tx.commit()?;
    Ok(Some(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::doomsday::score::{self, Kind};
    use crate::channels::discord::month::{parse_ist, testing::Month};

    #[test]
    fn doomsday_stats_needs_the_switch_and_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_str().unwrap();
        let mut settings = Month::off();
        settings.set("VIZIER_DOOMSDAY", "on");
        assert!(available(workspace).is_none());
        assert!(!runtime(workspace).exists());
        std::fs::create_dir(runtime(workspace)).unwrap();
        let _db = Connection::open(runtime(workspace).join(DB_NAME)).unwrap();
        assert!(available(workspace).is_some());
        settings.set("VIZIER_DOOMSDAY", "off");
        assert!(available(workspace).is_none());
    }

    #[test]
    fn doomsday_stats_accumulates_ist_days_and_carries_through_gaps() {
        let conn = doomsday::memory();
        let start = parse_ist("2026-12-12 20:00").unwrap();
        let midnight = parse_ist("2026-12-13 00:00").unwrap();
        let end = parse_ist("2026-12-15 00:00").unwrap();
        for (user, team, at, score) in [
            (1, Team::Avengers, midnight - 1, 10),
            (1, Team::Avengers, midnight, 20),
            (2, Team::XMen, midnight, 35),
            (3, Team::FantasticFour, midnight, 1_000),
            (2, Team::XMen, end + 1, 2_000),
        ] {
            score::add(
                &conn,
                user,
                team,
                Kind::Damage,
                score,
                at,
                &score.to_string(),
            )
            .unwrap();
        }
        let (teams, days) = Scores::read(&conn, end, &HashSet::from([3]))
            .unwrap()
            .standings(start..end, end);
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].day, "2026-12-12");
        assert_eq!(days[0].scores["avengers"], 10);
        assert_eq!(days[1].scores["avengers"], 30);
        assert_eq!(days[2].scores, days[1].scores);
        assert_eq!(days[2].scores["ff"], 0);
        assert_eq!((teams[0].key, teams[0].score), ("xmen", 35));
    }

    #[test]
    fn doomsday_stats_handles_uninitialized_tables_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_str().unwrap();
        let path = runtime(workspace);
        let starts = parse_ist("2026-12-12 20:00").unwrap();
        let ends = parse_ist("2027-01-01 00:00").unwrap();
        let people = BTreeMap::new();
        let window = starts..ends;
        assert!(
            read(
                workspace,
                window.clone(),
                starts,
                &HashSet::new(),
                &people,
                &[]
            )
            .unwrap()
            .is_none()
        );
        std::fs::create_dir(&path).unwrap();
        let db = Connection::open(path.join(DB_NAME)).unwrap();
        let event = read(workspace, window, starts, &HashSet::new(), &people, &[])
            .unwrap()
            .unwrap();
        assert_eq!(event.teams.len(), 4);
        assert!(event.teams.iter().all(|team| team.score == 0));
        assert_eq!(event.stones.len(), 6);
        assert!(event.stones.iter().all(|stone| stone.holder.is_none()));
        assert!(event.channels.is_empty());
        assert!(event.raids.is_empty());
        assert!(event.leaders.is_empty());
        let tables: i64 = db
            .query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tables, 0);
    }
}
