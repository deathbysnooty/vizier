//! Read-only Doomsday stats for the live endpoint and member profiles.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use rusqlite::{Connection, Error, OptionalExtension, Result, params};
use serde::Serialize;

use super::data::{self, Day};
use super::snapshot::Person;
use crate::channels::discord::control;
use crate::channels::discord::doomsday::{
    self, Joker, Phase, Stone,
    score::{DAILY_CAP, Kind},
};

const DB_NAME: &str = "doomsday.db";

fn runtime(workspace: &str) -> PathBuf {
    crate::utils::build_path(workspace, &[".runtime"])
}

pub(super) fn available(workspace: &str) -> Option<Range<i64>> {
    (doomsday::enabled() && runtime(workspace).join(DB_NAME).is_file())
        .then(|| doomsday::starts_at()..doomsday::ends_at())
}

#[derive(Serialize)]
pub(super) struct Event {
    updated: i64,
    phase: &'static str,
    daily_cap: i64,
    rules: Rules,
    squads_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    squads: Option<Vec<Standing>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    days: Option<Vec<Daily>>,
    stones: Vec<Holder>,
    raids: Vec<Raid>,
    live_raid: Option<LiveRaid>,
    next_raid: Option<RaidWindow>,
    channels: Vec<String>,
    leaders: Vec<Leader>,
    people: BTreeMap<String, (String, String)>,
    #[serde(skip)]
    members: BTreeMap<String, Member>,
}

impl Event {
    pub(super) fn member(&self, handle: &str) -> Option<&Member> {
        self.members.get(handle)
    }
}

#[derive(Serialize)]
struct Standing {
    key: String,
    name: String,
    color: String,
    score: i64,
    members: Vec<String>,
}

#[derive(Serialize)]
struct Daily {
    day: String,
    scores: BTreeMap<String, i64>,
}

#[derive(Default)]
struct SquadBoard {
    standings: Vec<Standing>,
    days: Vec<Daily>,
    memberships: HashMap<String, String>,
}

#[derive(Clone, Serialize)]
struct StoneAppearance {
    name: &'static str,
    color: String,
}

impl From<Stone> for StoneAppearance {
    fn from(stone: Stone) -> Self {
        Self {
            name: stone.name(),
            color: hex(stone.rgb()),
        }
    }
}

#[derive(Clone, Serialize)]
struct Holding {
    #[serde(flatten)]
    stone: StoneAppearance,
    held_since: Option<i64>,
    points: Option<i64>,
}

#[derive(Serialize)]
struct Holder {
    #[serde(flatten)]
    holding: Holding,
    occupied: bool,
    holder: Option<String>,
}

#[derive(Serialize)]
struct Raid {
    time: i64,
    won: bool,
    damage: i64,
    hitters: i64,
    top_hitters: Vec<RaidHitter>,
    #[serde(rename = "final")]
    final_battle: bool,
}

#[derive(Serialize)]
struct LiveRaid {
    hp: i64,
    max_hp: i64,
    ends_at: i64,
    top_hitters: Vec<RaidHitter>,
    #[serde(rename = "final")]
    final_battle: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct RaidWindow {
    starts_at: i64,
    ends_at: i64,
    #[serde(rename = "final")]
    final_battle: bool,
}

#[derive(Serialize)]
struct Leader {
    handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    squad: Option<String>,
    score: i64,
    today: i64,
    daily_points: i64,
    cards: Vec<Card>,
    snapper: bool,
}

#[derive(Default, Serialize)]
pub(super) struct Member {
    rank: usize,
    score: i64,
    today: i64,
    daily_points: i64,
    breakdown: Vec<Breakdown>,
    cards: Vec<PlayerCard>,
    stones: Vec<Holding>,
    snapper: bool,
    snaps: i64,
    recent: Vec<Recent>,
}

impl Member {
    pub(super) fn held_cards(&self) -> impl Iterator<Item = &Card> {
        self.cards
            .iter()
            .filter(|card| !card.used)
            .map(|card| &card.card)
    }
}

#[derive(Serialize)]
struct Recent {
    kind: &'static str,
    label: String,
    time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    damage: Option<i64>,
}

#[derive(Serialize)]
struct Breakdown {
    kind: &'static str,
    label: &'static str,
    points: i64,
}

const KINDS: [(Kind, &str); 10] = [
    (Kind::Damage, "Raid damage"),
    (Kind::RaidOutcome, "Raid outcome"),
    (Kind::StoneClaim, "Stone claims"),
    (Kind::StoneSteal, "Stone steals"),
    (Kind::StoneHeld, "Stone holding"),
    (Kind::Liberation, "Channel liberation"),
    (Kind::Card, "Joker grabs"),
    (Kind::Huang, "Huang trap"),
    (Kind::Snap, "The Snap"),
    (Kind::Final, "Final Battle"),
];

#[derive(Clone, Serialize)]
pub(super) struct Card {
    key: &'static str,
    name: &'static str,
    emoji: &'static str,
    effect: &'static str,
}

#[derive(Serialize)]
struct PlayerCard {
    #[serde(flatten)]
    card: Card,
    used: bool,
}

impl From<Joker> for Card {
    fn from(joker: Joker) -> Self {
        Self {
            key: joker.key(),
            name: joker.name(),
            emoji: joker.emoji(),
            effect: joker.effect(),
        }
    }
}

#[derive(Serialize)]
struct Milestone {
    key: &'static str,
    label: &'static str,
    start: i64,
    end: Option<i64>,
}

#[derive(Serialize)]
struct Rules {
    jokers: Vec<Card>,
    stones: Vec<StoneAppearance>,
    timeline: Vec<Milestone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    squad_size: Option<usize>,
    raids_per_day: usize,
}

fn rules(window: &Range<i64>, final_at: i64, raids_per_day: usize, squads_enabled: bool) -> Rules {
    let (marvel_start, marvel_end) = doomsday::marvel_week();
    Rules {
        jokers: Joker::ALL.into_iter().map(Card::from).collect(),
        stones: Stone::ALL.into_iter().map(StoneAppearance::from).collect(),
        timeline: [
            ("start", "Solo play opens", window.start, None),
            (
                "marvel",
                "Marvel week",
                marvel_start,
                Some(marvel_end.saturating_sub(1)),
            ),
            (
                "release",
                "Release + Spoiler Shield",
                doomsday::release_at(),
                None,
            ),
            ("squads", "Squads open", doomsday::squads_at(), None),
            ("final", "Final Battle", final_at, None),
            ("results", "Results + titles", window.end, None),
        ]
        .into_iter()
        .filter(|(key, ..)| *key != "squads" || squads_enabled)
        .map(|(key, label, start, end)| Milestone {
            key,
            label,
            start,
            end,
        })
        .collect(),
        squad_size: squads_enabled.then(doomsday::squad_size),
        raids_per_day,
    }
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
struct Tally {
    score: i64,
    today: i64,
    daily_points: i64,
    breakdown: HashMap<String, i64>,
}

impl Tally {
    fn add(&mut self, kind: String, amount: i64, today: bool) {
        self.score += amount;
        if today {
            self.today += amount;
            // Huang reduces the score while leaving the day's earning allowance used.
            if amount > 0 && kind != Kind::Final.key() && kind != Kind::Snap.key() {
                self.daily_points += amount;
            }
        }
        *self.breakdown.entry(kind).or_default() += amount;
    }

    fn public(&self) -> Member {
        let breakdown = KINDS
            .into_iter()
            .filter_map(|(kind, label)| {
                let kind = kind.key();
                Some(Breakdown {
                    kind,
                    label,
                    points: *self.breakdown.get(kind)?,
                })
            })
            .collect();
        Member {
            score: self.score,
            today: self.today,
            daily_points: self.daily_points.clamp(0, DAILY_CAP),
            breakdown,
            ..Member::default()
        }
    }
}

#[derive(Default)]
struct Scores {
    days: BTreeMap<Day, BTreeMap<i64, i64>>,
    members: HashMap<u64, Tally>,
    credited_squads: HashSet<i64>,
}

impl Scores {
    fn read(
        conn: &Connection,
        cutoff: i64,
        today: Day,
        hidden: &HashSet<u64>,
        people: &BTreeMap<u64, Person>,
        squads_enabled: bool,
    ) -> Result<Self> {
        let mut out = Self::default();
        let has_squad_col: bool = squads_enabled && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('dd_score') WHERE name = 'squad_id')",
            [],
            |row| row.get(0),
        )?;
        let sql = if has_squad_col {
            "SELECT user_id, squad_id, ts, amount, kind FROM dd_score WHERE ts <= ?1"
        } else {
            // A read-only snapshot can run before startup has migrated the old ledger.
            "SELECT user_id, NULL, ts, amount, kind FROM dd_score WHERE ts <= ?1"
        };
        let Some(mut stmt) = optional_table(conn.prepare(sql))? else {
            return Ok(out);
        };
        let mut rows = stmt.query([cutoff])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            let day = data::today(row.get(2)?);
            let amount: i64 = row.get(3)?;
            let kind: String = row.get(4)?;
            let squad_bonus = kind == Kind::SquadBonus.key();
            if !squad_bonus && (user == 0 || hidden.contains(&user)) {
                continue;
            }
            if let Some(squad) = row.get::<_, Option<i64>>(1)? {
                *out.days.entry(day).or_default().entry(squad).or_default() += amount;
                if !squad_bonus && people.contains_key(&user) {
                    out.credited_squads.insert(squad);
                }
            }
            if !squad_bonus && people.contains_key(&user) {
                out.members
                    .entry(user)
                    .or_default()
                    .add(kind, amount, day == today);
            }
        }
        Ok(out)
    }

    fn standings(
        &self,
        conn: &Connection,
        window: Range<i64>,
        cutoff: i64,
        people: &BTreeMap<u64, Person>,
    ) -> Result<SquadBoard> {
        let Some(mut stmt) = optional_table(conn.prepare(
            "SELECT s.id, s.name, s.colour, m.user_id FROM dd_squad s
             LEFT JOIN dd_squad_member m ON m.squad_id = s.id AND m.joined_ts <= ?1
             WHERE s.dissolved_ts IS NULL",
        ))?
        else {
            return Ok(SquadBoard::default());
        };
        let mut rows = stmt.query([cutoff])?;
        let mut squads = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let [_alpha, r, g, b] = row.get::<_, u32>(2)?.to_be_bytes();
            let member = row
                .get::<_, Option<i64>>(3)?
                .and_then(|user| people.get(&(user as u64)));
            if let std::collections::btree_map::Entry::Vacant(entry) = squads.entry(id) {
                entry.insert(Standing {
                    key: String::new(),
                    name: super::label(row.get_ref(1)?.as_str()?),
                    color: hex([r, g, b]),
                    score: 0,
                    members: Vec::new(),
                });
            }
            if let Some(member) = member
                && let Some(standing) = squads.get_mut(&id)
            {
                standing.members.push(member.handle.clone());
            }
        }

        let mut standings: Vec<_> = squads
            .into_iter()
            .filter(|(id, squad)| !squad.members.is_empty() || self.credited_squads.contains(id))
            .collect();
        if standings.is_empty() {
            return Ok(SquadBoard::default());
        }
        for (_, squad) in &mut standings {
            squad.members.sort_unstable();
        }
        standings.sort_by(|(_, a), (_, b)| {
            (&a.name, &a.color, &a.members).cmp(&(&b.name, &b.color, &b.members))
        });
        let mut memberships = HashMap::new();
        let mut squads: BTreeMap<_, _> = standings
            .into_iter()
            .enumerate()
            .map(|(index, (internal, mut squad))| {
                // Keys connect squads to the race series within this response.
                squad.key = format!("s{}", index + 1);
                for member in &squad.members {
                    memberships.insert(member.clone(), squad.key.clone());
                }
                (internal, squad)
            })
            .collect();

        let first = data::today(window.start);
        let last = data::today(cutoff.min(window.end.saturating_sub(1)));
        let mut days: BTreeMap<_, _> = (first..=last).map(|day| (day, None)).collect();
        days.extend(self.days.iter().map(|(&day, scores)| (day, Some(scores))));
        let days = days
            .into_iter()
            .map(|(day, scores)| {
                if let Some(scores) = scores {
                    for (id, score) in scores {
                        if let Some(squad) = squads.get_mut(id) {
                            squad.score += score;
                        }
                    }
                }
                Daily {
                    day: data::day_label(day),
                    scores: squads.values().map(|s| (s.key.clone(), s.score)).collect(),
                }
            })
            .collect();
        let mut standings: Vec<_> = squads.into_values().collect();
        standings.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        Ok(SquadBoard {
            standings,
            days,
            memberships,
        })
    }
}

fn stone_holders(
    conn: &Connection,
    cutoff: i64,
    people: &BTreeMap<u64, Person>,
    members: &mut BTreeMap<String, Member>,
) -> Result<Vec<Holder>> {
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

    Stone::ALL
        .into_iter()
        .map(|stone| {
            let user = holders.get(&stone).copied();
            let mut holding = Holding {
                stone: stone.into(),
                held_since: None,
                points: None,
            };
            let mut holder = None;
            if let Some(user) = user
                && let Some(person) = people.get(&user)
            {
                (holding.held_since, holding.points) = holding_score(conn, cutoff, stone, user)?;
                members
                    .entry(person.handle.clone())
                    .or_default()
                    .stones
                    .push(holding.clone());
                holder = Some(person.handle.clone());
            }
            Ok(Holder {
                holding,
                holder,
                occupied: user.is_some(),
            })
        })
        .collect()
}

fn holding_score(
    conn: &Connection,
    cutoff: i64,
    stone: Stone,
    user: u64,
) -> Result<(Option<i64>, Option<i64>)> {
    // Defending a Clash keeps the same holder and does not start a new holding.
    let acquired = optional_table(
        conn.query_row(
            "SELECT id, challenger IS NOT NULL, COALESCE(first_correct_at_ms / 1000, closed_at)
             FROM dd_stone_round
             WHERE stone = ?1 AND winner = ?2 AND closed_at <= ?3
             AND (challenger IS NULL OR challenger = winner)
             ORDER BY closed_at DESC, id DESC LIMIT 1",
            params![stone.key(), user as i64, cutoff],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional(),
    )?
    .flatten();
    let Some((round, clash, since)) = acquired else {
        return Ok((None, None));
    };
    let action = if clash { "steal" } else { "claim" };
    let acquired_key = format!("stone:{action}:{round}");
    let held_prefix = format!("stone:held:{}:{user}:", stone.key());
    let points = optional_table(conn.query_row(
        "SELECT COALESCE(SUM(amount), 0) FROM dd_score
         WHERE user_id = ?1 AND ts <= ?2
         AND (dedupe = ?3 OR (kind = 'stone_held' AND ts >= ?4
             AND substr(dedupe, 1, length(?5)) = ?5))",
        params![user as i64, cutoff, acquired_key, since, held_prefix],
        |row| row.get(0),
    ))?;
    Ok((Some(since), points))
}

fn stone_activity(
    conn: &Connection,
    cutoff: i64,
    people: &BTreeMap<u64, Person>,
    members: &mut BTreeMap<String, Member>,
) -> Result<()> {
    let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT stone, challenger, holder, first_correct_by, winner, closed_at,
                first_correct_at_ms / 1000
         FROM dd_stone_round WHERE started_at <= ?1 ORDER BY id DESC",
    ))?
    else {
        return Ok(());
    };
    let mut rows = stmt.query([cutoff])?;
    while let Some(row) = rows.next()? {
        let stone = row
            .get::<_, Option<String>>(0)?
            .as_deref()
            .and_then(Stone::from_key);
        let challenger: Option<i64> = row.get(1)?;
        let holder: Option<i64> = row.get(2)?;
        let answered_at: Option<i64> = row.get(6)?;
        let answerer: Option<i64> = row.get(3)?;
        let winner: Option<i64> = row.get(4)?;
        let closed_at: Option<i64> = row.get(5)?;
        for user in [
            challenger,
            holder,
            answerer.filter(|_| answered_at.is_some_and(|at| at <= cutoff)),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(person) = people.get(&(user as u64)) {
                members.entry(person.handle.clone()).or_default();
            }
        }
        if let Some(closed_at) = closed_at.filter(|&at| at <= cutoff)
            && let Some(person) = winner.and_then(|user| people.get(&(user as u64)))
        {
            let recent = &mut members.entry(person.handle.clone()).or_default().recent;
            let (kind, label) = match (stone, challenger) {
                (Some(stone), None) => ("stone_claim", format!("Claimed {}", stone.name())),
                (Some(stone), Some(user)) if Some(user) == winner => {
                    ("stone_steal", format!("Stole {}", stone.name()))
                }
                (Some(stone), Some(_)) => ("stone_defend", format!("Kept {}", stone.name())),
                (None, _) => ("trivia", "Solved a Doomsday riddle".to_owned()),
            };
            recent.push(Recent {
                kind,
                label,
                time: answered_at.unwrap_or(closed_at).min(closed_at),
                damage: None,
            });
        }
    }
    Ok(())
}

fn read_cards(
    conn: &Connection,
    cutoff: i64,
    people: &BTreeMap<u64, Person>,
    members: &mut BTreeMap<String, Member>,
) -> Result<()> {
    if let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT user_id, card, COALESCE(used_ts <= ?1, 0) FROM dd_cards
         WHERE got_ts <= ?1 ORDER BY got_ts DESC, id DESC",
    ))? {
        let mut rows = stmt.query([cutoff])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if let Some(person) = people.get(&user)
                && let Some(card) = Joker::from_key(row.get_ref(1)?.as_str()?)
            {
                members
                    .entry(person.handle.clone())
                    .or_default()
                    .cards
                    .push(PlayerCard {
                        card: card.into(),
                        used: card == Joker::Huang || row.get(2)?,
                    });
            }
        }
    }
    if let Some(mut stmt) = optional_table(
        conn.prepare("SELECT user_id, COUNT(*) FROM dd_snaps WHERE ts <= ?1 GROUP BY user_id"),
    )? {
        let mut rows = stmt.query([cutoff])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, i64>(0)? as u64;
            if let Some(person) = people.get(&user) {
                let member = members.entry(person.handle.clone()).or_default();
                member.snapper = true;
                member.snaps = row.get(1)?;
            }
        }
    }
    Ok(())
}

fn held_channels(conn: &Connection, cutoff: i64, public: &[(u64, String)]) -> Result<Vec<String>> {
    let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT channel_id FROM dd_raid_takeovers WHERE state = 'held' AND taken_at <= ?1",
    ))?
    else {
        return Ok(Vec::new());
    };
    let taken: HashSet<_> = stmt
        .query_map([cutoff], |row| Ok(row.get::<_, i64>(0)? as u64))?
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

#[derive(Serialize)]
struct RaidHitter {
    handle: String,
    damage: i64,
}

#[derive(Default)]
struct RaidActivity {
    damage: i64,
    hitters: i64,
    top_hitters: Vec<RaidHitter>,
}

fn raid_activity(
    conn: &Connection,
    cutoff: i64,
    hidden: &HashSet<u64>,
    people: &BTreeMap<u64, Person>,
    members: &mut BTreeMap<String, Member>,
) -> Result<HashMap<i64, RaidActivity>> {
    let mut activity = HashMap::<i64, RaidActivity>::new();
    let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT h.raid_id, h.user_id, h.damage, r.final_battle,
                COALESCE(h.last_hit_ms / 1000, r.finished_at, r.created_at)
         FROM dd_raid_hitters h JOIN dd_raids r ON r.id = h.raid_id
         WHERE r.created_at <= ?1
         ORDER BY h.damage DESC, h.user_id",
    ))?
    else {
        return Ok(activity);
    };
    let mut rows = stmt.query([cutoff])?;
    while let Some(row) = rows.next()? {
        let user = row.get::<_, i64>(1)? as u64;
        let time: i64 = row.get(4)?;
        if user == 0 || hidden.contains(&user) || time > cutoff {
            continue;
        }
        let damage: i64 = row.get(2)?;
        let hits = activity.entry(row.get(0)?).or_default();
        hits.damage += damage;
        hits.hitters += 1;
        if let Some(person) = people.get(&user) {
            if hits.top_hitters.len() < 5 {
                hits.top_hitters.push(RaidHitter {
                    handle: person.handle.clone(),
                    damage,
                });
            }
            let label = if row.get(3)? {
                "Hit Doom in the Final Battle"
            } else {
                "Hit Doom"
            };
            members
                .entry(person.handle.clone())
                .or_default()
                .recent
                .push(Recent {
                    kind: "raid_hit",
                    label: label.to_owned(),
                    time,
                    damage: Some(damage),
                });
        }
    }
    Ok(activity)
}

fn raids(
    conn: &Connection,
    cutoff: i64,
    activity: &mut HashMap<i64, RaidActivity>,
) -> Result<Vec<Raid>> {
    let Some(mut stmt) = optional_table(conn.prepare(
        "SELECT id, finished_at, state = 'won', final_battle
         FROM dd_raids WHERE state IN ('won', 'lost') AND finished_at <= ?1
         ORDER BY finished_at DESC, id DESC",
    ))?
    else {
        return Ok(Vec::new());
    };
    stmt.query_map([cutoff], |row| {
        let RaidActivity {
            damage,
            hitters,
            top_hitters,
        } = activity.remove(&row.get(0)?).unwrap_or_default();
        Ok(Raid {
            time: row.get(1)?,
            won: row.get(2)?,
            final_battle: row.get(3)?,
            damage,
            hitters,
            top_hitters,
        })
    })?
    .collect()
}

fn live_raid(
    conn: &Connection,
    now: i64,
    phase: Phase,
    activity: &mut HashMap<i64, RaidActivity>,
) -> Result<Option<LiveRaid>> {
    if !matches!(phase, Phase::Running | Phase::Final) {
        return Ok(None);
    }
    optional_table(
        conn.query_row(
            "SELECT hp, max_hp, ends_at, final_battle, id FROM dd_raids
             WHERE state = 'open' AND final_battle = ?1 AND message_id IS NOT NULL
             AND created_at <= ?2 AND ends_at > ?2",
            params![phase == Phase::Final, now],
            |row| {
                Ok(LiveRaid {
                    hp: row.get(0)?,
                    max_hp: row.get(1)?,
                    ends_at: row.get(2)?,
                    final_battle: row.get(3)?,
                    top_hitters: activity
                        .remove(&row.get(4)?)
                        .unwrap_or_default()
                        .top_hitters,
                })
            },
        )
        .optional(),
    )
    .map(Option::flatten)
}

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
const IST_OFFSET: i64 = 5 * HOUR + 30 * 60;
// Match the gameplay schedule, publishing only its window, never the randomized start.
const RAID_HOURS: [(i64, i64); 3] = [(12, 16), (18, 22), (22, 25)];

fn next_raid(
    conn: &Connection,
    window: &Range<i64>,
    final_at: i64,
    now: i64,
    raids_per_day: usize,
) -> Result<Option<RaidWindow>> {
    if now >= window.end {
        return Ok(None);
    }
    let mut scheduled = HashSet::new();
    if let Some(mut stmt) = optional_table(
        conn.prepare("SELECT slot, final_battle FROM dd_raids WHERE created_at <= ?1"),
    )? {
        scheduled = stmt
            .query_map([now], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?))
            })?
            .collect::<Result<_>>()?;
    }

    let normal_end = final_at.min(window.end);
    let earliest = now.max(window.start);
    if raids_per_day > 0 && earliest < normal_end {
        let midnight = i64::from(data::today(earliest)) * DAY - IST_OFFSET;
        let mut day = midnight - DAY;
        while day < normal_end {
            // Gameplay clips out-of-event windows before applying the daily limit.
            let slots = RAID_HOURS
                .into_iter()
                .map(|(lo, hi)| {
                    (
                        day + lo * HOUR,
                        (day + lo * HOUR).max(window.start),
                        (day + hi * HOUR).min(normal_end),
                    )
                })
                .filter(|&(_, starts, ends)| starts < ends)
                .take(raids_per_day);
            for (key, starts_at, ends_at) in slots {
                if ends_at > now && !scheduled.contains(&(key, false)) {
                    return Ok(Some(RaidWindow {
                        starts_at,
                        ends_at,
                        final_battle: false,
                    }));
                }
            }
            day += DAY;
        }
    }
    let final_end = window.end.saturating_sub(120);
    let starts_at = final_at.max(window.start);
    Ok(
        (starts_at < final_end && now < final_end && !scheduled.contains(&(0, true))).then_some(
            RaidWindow {
                starts_at,
                ends_at: final_end,
                final_battle: true,
            },
        ),
    )
}

fn profile_directory(
    people: &BTreeMap<u64, Person>,
    members: &BTreeMap<String, Member>,
) -> BTreeMap<String, (String, String)> {
    people
        .values()
        .filter(|person| members.contains_key(&person.handle))
        .map(|person| {
            (
                person.handle.clone(),
                (person.name.clone(), person.avatar.clone()),
            )
        })
        .collect()
}

fn project(
    conn: &Connection,
    window: Range<i64>,
    now: i64,
    hidden: &HashSet<u64>,
    people: &BTreeMap<u64, Person>,
    public: &[(u64, String)],
    squads_enabled: bool,
) -> Result<Event> {
    let cutoff = now.min(window.end.saturating_sub(1));
    let final_at = doomsday::final_at();
    let phase = doomsday::phase_at(true, window.start, final_at, window.end, now);
    let raids_per_day =
        control::number("VIZIER_DOOMSDAY_RAIDS_PER_DAY", 3).min(RAID_HOURS.len() as u64) as usize;
    let scores = Scores::read(
        conn,
        cutoff,
        data::today(now),
        hidden,
        people,
        squads_enabled,
    )?;
    let SquadBoard {
        standings: squads,
        days,
        memberships,
    } = if squads_enabled {
        scores.standings(conn, window.clone(), cutoff, people)?
    } else {
        SquadBoard::default()
    };

    let mut members: BTreeMap<_, _> = scores
        .members
        .iter()
        .filter_map(|(user, tally)| Some((people.get(user)?.handle.clone(), tally.public())))
        .collect();
    read_cards(conn, cutoff, people, &mut members)?;
    let stones = stone_holders(conn, cutoff, people, &mut members)?;
    stone_activity(conn, cutoff, people, &mut members)?;
    let mut activity = raid_activity(conn, cutoff, hidden, people, &mut members)?;
    for handle in memberships.keys() {
        members.entry(handle.clone()).or_default();
    }
    let mut board: Vec<_> = people
        .iter()
        .filter_map(|(&user, person)| {
            let member = members.get(&person.handle)?;
            Some((Reverse(member.score), user, &person.handle))
        })
        .collect();
    board.sort_unstable();
    let mut leaders = Vec::new();
    for (index, (_, _, handle)) in board.into_iter().enumerate() {
        let Some(member) = members.get_mut(handle) else {
            continue;
        };
        member.rank = index + 1;
        member.recent.sort_by_key(|event| Reverse(event.time));
        member.recent.truncate(12);
        if index < 50 {
            leaders.push(Leader {
                handle: handle.clone(),
                squad: memberships.get(handle).cloned(),
                score: member.score,
                today: member.today,
                daily_points: member.daily_points,
                cards: member.held_cards().cloned().collect(),
                snapper: member.snapper,
            });
        }
    }
    let people = profile_directory(people, &members);

    Ok(Event {
        updated: now,
        phase: match phase {
            Phase::Off => "off",
            Phase::Before => "before",
            Phase::Running => "running",
            Phase::Final => "final",
            Phase::Over => "over",
        },
        daily_cap: DAILY_CAP,
        rules: rules(&window, final_at, raids_per_day, squads_enabled),
        squads_enabled,
        squads: squads_enabled.then_some(squads),
        days: squads_enabled.then_some(days),
        stones,
        raids: raids(conn, cutoff, &mut activity)?,
        live_raid: live_raid(conn, now, phase, &mut activity)?,
        next_raid: next_raid(conn, &window, final_at, now, raids_per_day)?,
        channels: held_channels(conn, cutoff, public)?,
        leaders,
        people,
        members,
    })
}

pub(super) fn read(
    workspace: &str,
    window: Range<i64>,
    now: i64,
    hidden: &HashSet<u64>,
    people: &BTreeMap<u64, Person>,
    public: &[(u64, String)],
    squads_enabled: bool,
) -> Result<Option<Event>> {
    let Some(mut conn) = data::readonly(&runtime(workspace), DB_NAME)? else {
        return Ok(None);
    };
    let tx = conn.transaction()?;
    let event = project(&tx, window, now, hidden, people, public, squads_enabled)?;
    tx.commit()?;
    Ok(Some(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::doomsday::{score, squad};
    use crate::channels::discord::month::{parse_ist, testing::Month};

    fn at(value: &str) -> i64 {
        parse_ist(value).unwrap()
    }

    fn public_person(user: u64) -> (u64, Person) {
        (
            user,
            Person {
                handle: format!("member-{user}"),
                name: format!("Member {user}"),
                avatar: String::new(),
                house: None,
            },
        )
    }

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
    fn doomsday_stats_accumulates_ist_days_and_keeps_squad_bonus_out_of_solo() {
        let mut conn = doomsday::memory();
        let start = at("2026-12-12 20:00");
        let midnight = at("2026-12-13 00:00");
        let end = at("2026-12-15 00:00");
        let nova = squad::create(&mut conn, 1, "Nova Crew", start).unwrap().id;
        let metro = squad::create(&mut conn, 2, "Metro Crew", start).unwrap().id;
        let hidden_squad = squad::create(&mut conn, 3, "Hidden Crew", start)
            .unwrap()
            .id;
        for (index, (user, squad_id, kind, amount, ts)) in [
            (1, Some(nova), Kind::Damage, 10, midnight - 1),
            (1, Some(nova), Kind::RaidOutcome, 20, midnight),
            (1, None, Kind::Damage, 50, start),
            (2, Some(metro), Kind::Damage, 35, midnight),
            (3, Some(hidden_squad), Kind::Damage, 150, midnight),
            (0, Some(nova), Kind::SquadBonus, 300, midnight),
            (2, Some(metro), Kind::Damage, 100, end),
        ]
        .into_iter()
        .enumerate()
        {
            score::add(&conn, user, squad_id, kind, amount, ts, &index.to_string()).unwrap();
        }
        let hidden = HashSet::from([3]);
        let people = [public_person(1), public_person(2)].into();
        let event = project(&conn, start..end, end, &hidden, &people, &[], true).unwrap();

        let squads = event.squads.as_ref().unwrap();
        let days = event.days.as_ref().unwrap();
        assert_eq!(squads.len(), 2);
        let squad = &squads[0];
        assert_eq!(squad.name, "Nova Crew");
        assert_eq!(squad.score, 330);
        assert_eq!(squad.members, ["member-1"]);
        assert_eq!(squads[1].score, 35);
        assert_eq!(days.len(), 3);
        assert_eq!(days[0].day, "2026-12-12");
        assert_eq!(days[0].scores[&squad.key], 10);
        assert_eq!(days[1].scores[&squad.key], 330);
        assert_eq!(days[2].scores, days[1].scores);
        assert_eq!(event.member("member-1").unwrap().score, 80);
        assert_eq!(event.member("member-2").unwrap().score, 35);
        assert!(event.member("member-3").is_none());
        assert_eq!(event.leaders.len(), 2);

        let solo = project(&conn, start..end, end, &hidden, &people, &[], false).unwrap();
        assert_eq!(solo.member("member-1").unwrap().score, 80);
        let solo = serde_json::to_value(solo).unwrap();
        assert_eq!(solo["squads_enabled"], false);
        assert!(solo.get("squads").is_none());
        assert!(solo.get("days").is_none());
        assert!(solo["rules"].get("squad_size").is_none());
        assert!(solo["leaders"][0].get("squad").is_none());
        assert!(!solo.to_string().contains("Squads open"));
        assert!(!solo.to_string().contains("Nova Crew"));
    }

    #[test]
    fn doomsday_stats_uses_earned_cap_and_public_top_fifty() {
        let conn = doomsday::memory();
        let start = at("2026-12-12 20:00");
        let now = at("2026-12-31 23:30");
        let day_start = at("2026-12-31 00:00");
        let end = at("2027-01-01 00:00");
        for (index, (kind, amount, ts)) in [
            (Kind::Damage, 125, day_start - 1),
            (Kind::Damage, 150, day_start),
            (Kind::RaidOutcome, 60, now - 4),
            (Kind::Huang, -25, now - 3),
            (Kind::Snap, 300, now - 2),
            (Kind::Final, 500, now - 1),
            (Kind::Card, 10, now + 1),
        ]
        .into_iter()
        .enumerate()
        {
            score::add(&conn, 1, None, kind, amount, ts, &index.to_string()).unwrap();
        }

        let people = (1..=55).map(public_person).collect();
        for user in 2..=55 {
            score::add(
                &conn,
                user,
                None,
                Kind::Damage,
                1,
                now,
                &format!("other:{user}"),
            )
            .unwrap();
        }
        let event = project(&conn, start..end, now, &HashSet::new(), &people, &[], false).unwrap();
        let member = event.member("member-1").unwrap();
        assert_eq!(
            (member.score, member.today, member.daily_points),
            (1110, 985, 210)
        );
        let score_by_kind: BTreeMap<_, _> = member
            .breakdown
            .iter()
            .map(|row| (row.kind, row.points))
            .collect();
        assert_eq!(
            score_by_kind,
            BTreeMap::from([
                ("damage", 275),
                ("final", 500),
                ("huang", -25),
                ("raid_outcome", 60),
                ("snap", 300),
            ]),
        );
        assert_eq!(event.leaders.len(), 50);
        assert_eq!(event.leaders.first().unwrap().handle, "member-1");
        assert_eq!(event.leaders.last().unwrap().handle, "member-50");
        assert_eq!(event.people.len(), 55);
        assert!(event.people.contains_key("member-55"));
        assert_eq!(event.member("member-55").unwrap().rank, 55);
    }

    #[test]
    fn doomsday_stats_reads_current_stone_run_active_jokers_and_snap_badge() {
        let conn = doomsday::memory();
        let start = at("2026-12-12 20:00");
        let now = at("2026-12-20 21:30");
        let end = at("2027-01-01 00:00");
        conn.execute_batch(
            "INSERT INTO dd_stone_holding VALUES ('space', 1), ('mind', 2);
             INSERT INTO dd_cards (user_id,card,got_ts,used_ts,drop_id) VALUES
               (1,'huang',10,NULL,1), (1,'chai_break',20,30,2),
               (1,'jio_network_down',30,NULL,3), (1,'mummy_ka_phone',40,NULL,4),
               (2,'chai_break',80,NULL,5);
             INSERT INTO dd_snaps (user_id,ts) VALUES (1,10), (1,100), (2,100);",
        )
        .unwrap();
        for (round, challenger, holder, ts) in [
            (1, None, None, now - DAY - 20),
            (2, Some(1), Some(2), now - 20),
            (3, Some(3), Some(1), now - 10),
        ] {
            conn.execute(
                "INSERT INTO dd_stone_round
                 (id, channel_id, stone, riddle, started_at, closed_at, first_correct_at_ms,
                  challenger, holder, winner)
                 VALUES (?1, 99, 'space', 'riddle', ?4-30, ?4, (?4-2)*1000, ?2, ?3, 1)",
                params![round, challenger, holder, ts],
            )
            .unwrap();
        }
        for (kind, points, ts, key) in [
            (Kind::StoneClaim, 50, now - DAY - 22, "stone:claim:1"),
            (
                Kind::StoneHeld,
                15,
                now - DAY - 10,
                "stone:held:space:1:previous",
            ),
            (Kind::StoneSteal, 42, now - 22, "stone:steal:2"),
            (Kind::StoneHeld, 3, now - 1, "stone:held:space:1:today"),
            (Kind::StoneHeld, 15, now - 1, "stone:held:mind:1:today"),
        ] {
            score::add(&conn, 1, None, kind, points, ts, key).unwrap();
        }
        let event = project(
            &conn,
            start..end,
            now,
            &HashSet::from([2]),
            &[public_person(1)].into(),
            &[],
            false,
        )
        .unwrap();
        assert_eq!(event.stones[0].holder.as_deref(), Some("member-1"));
        assert_eq!(event.stones[0].holding.held_since, Some(now - 22));
        assert_eq!(event.stones[0].holding.points, Some(45));
        assert!(event.stones[1].occupied);
        assert!(event.stones[1].holder.is_none());
        assert!(event.stones[1].holding.points.is_none());
        let member = event.member("member-1").unwrap();
        assert!(member.snapper);
        assert_eq!(member.snaps, 2);
        assert_eq!(member.cards.len(), 4);
        assert_eq!(member.cards[0].card.effect, Joker::MummyKaPhone.effect());
        assert_eq!(member.cards[1].card.key, Joker::JioNetworkDown.key());
        assert_eq!(member.cards[2].card.key, Joker::ChaiBreak.key());
        assert!(member.cards[2].used);
        assert!(member.cards[3].used);
        assert!(!member.cards[0].used);
        assert_eq!(member.stones.len(), 1);
        assert_eq!(event.leaders[0].cards.len(), 2);
        assert!(event.leaders[0].snapper);
        assert!(event.member("member-2").is_none());
        assert_eq!(member.recent[0].kind, "stone_defend");
        assert_eq!(member.recent[1].kind, "stone_steal");
        assert_eq!(member.recent[2].kind, "stone_claim");
    }

    #[test]
    fn doomsday_stats_finds_players_with_no_ledger_rows() {
        let conn = doomsday::memory();
        let start = at("2026-12-12 20:00");
        let now = start + 360;
        let end = at("2027-01-01 00:00");
        conn.execute(
            "INSERT INTO dd_raids
             (id,slot,guild_id,channel_id,message_id,created_at,launch_by,ends_at,hp,max_hp,final_battle)
             VALUES (1,1,1,2,3,?1,?1,?2+30,100,120,0)",
            params![start, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dd_raid_hitters (raid_id,user_id,name,damage,last_hit_ms,power_used)
             VALUES (1,1,'Raid hitter',20,?1*1000,0)",
            [now - 1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dd_stone_round
             (channel_id,stone,riddle,started_at,closed_at,challenger,holder,first_correct_by,
              first_correct_at_ms,winner)
             VALUES (99,'mind','riddle',?1-40,?1,2,3,4,(?1-2)*1000,2),
                    (99,NULL,'riddle',?1-20,?1+1,NULL,NULL,7,(?1+1)*1000,7)",
            [now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dd_cards (user_id,card,got_ts,used_ts)
             VALUES (5,'chai_break',?1-10,?1-1), (8,'chai_break',?1+1,NULL)",
            [now],
        )
        .unwrap();
        conn.execute("INSERT INTO dd_snaps (user_id,ts) VALUES (6,?1)", [now])
            .unwrap();

        let people = (1..=9).map(public_person).collect();
        let event = project(&conn, start..end, now, &HashSet::new(), &people, &[], false).unwrap();
        assert_eq!(event.people.len(), 6);
        let recent = &event.member("member-1").unwrap().recent[0];
        assert_eq!(
            (recent.kind, recent.time, recent.damage),
            ("raid_hit", now - 1, Some(20))
        );
        let live = event.live_raid.as_ref().unwrap();
        assert_eq!(live.top_hitters[0].handle, "member-1");
        assert_eq!(
            event.member("member-2").unwrap().recent[0].kind,
            "stone_steal"
        );
        assert!(event.member("member-5").unwrap().cards[0].used);
        assert_eq!(event.member("member-6").unwrap().snaps, 1);
        for user in 7..=9 {
            assert!(event.member(&format!("member-{user}")).is_none());
        }
    }

    #[test]
    fn doomsday_stats_raid_windows_skip_played_slots_and_carry_past_ist_midnight() {
        let conn = doomsday::memory();
        let start = at("2026-12-12 20:00");
        let end = at("2027-01-01 00:00");
        let final_at = at("2026-12-31 23:00");
        let tonight = at("2026-12-12 22:00");
        let evening = tonight - 4 * HOUR;
        let window = start..end;
        assert_eq!(
            next_raid(&conn, &window, final_at, start - HOUR, 1).unwrap(),
            Some(RaidWindow {
                starts_at: start,
                ends_at: tonight,
                final_battle: false,
            }),
        );
        conn.execute(
            "INSERT INTO dd_raids
             (slot, guild_id, channel_id, message_id, created_at, launch_by, ends_at, hp,
              max_hp, final_battle)
             VALUES (?1, 1, 2, 3, ?2, ?3, ?3, 450, 600, 0)",
            params![evening, start, start + 360],
        )
        .unwrap();
        let mut activity = HashMap::new();
        let live = live_raid(&conn, start + 1, Phase::Running, &mut activity)
            .unwrap()
            .unwrap();
        assert_eq!((live.hp, live.max_hp), (450, 600));
        assert!(
            live_raid(&conn, start + 360, Phase::Running, &mut activity)
                .unwrap()
                .is_none()
        );
        assert!(
            live_raid(&conn, start + 1, Phase::Final, &mut activity)
                .unwrap()
                .is_none()
        );
        for now in [start + 1, tonight + 2 * HOUR + 60] {
            assert_eq!(
                next_raid(&conn, &window, final_at, now, 3).unwrap(),
                Some(RaidWindow {
                    starts_at: tonight,
                    ends_at: tonight + 3 * HOUR,
                    final_battle: false,
                }),
            );
        }
        assert_eq!(
            next_raid(&conn, &window, final_at, start, 0).unwrap(),
            Some(RaidWindow {
                starts_at: final_at,
                ends_at: end - 120,
                final_battle: true,
            }),
        );
        assert!(
            next_raid(&conn, &window, final_at, end, 3)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn doomsday_stats_handles_uninitialized_tables_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_str().unwrap();
        let path = runtime(workspace);
        let starts = at("2026-12-12 20:00");
        let ends = at("2027-01-01 00:00");
        let people = BTreeMap::new();
        let window = starts..ends;
        assert!(
            read(
                workspace,
                window.clone(),
                starts,
                &HashSet::new(),
                &people,
                &[],
                false,
            )
            .unwrap()
            .is_none()
        );
        std::fs::create_dir(&path).unwrap();
        let db = Connection::open(path.join(DB_NAME)).unwrap();
        let event = read(
            workspace,
            window,
            starts,
            &HashSet::new(),
            &people,
            &[],
            false,
        )
        .unwrap()
        .unwrap();
        assert!(event.squads.is_none());
        assert!(event.days.is_none());
        assert_eq!(event.stones.len(), 6);
        assert!(event.stones.iter().all(|stone| stone.holder.is_none()));
        assert!(event.channels.is_empty());
        assert!(event.raids.is_empty());
        assert!(event.leaders.is_empty());
        assert!(event.live_raid.is_none());
        assert_eq!(event.rules.jokers.len(), 5);
        let tables: i64 = db
            .query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tables, 0);
    }
}
