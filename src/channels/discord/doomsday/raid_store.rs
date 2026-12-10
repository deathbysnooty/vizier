//! Raid state, combat, and scoring. Network operations happen after committing SQLite changes.

use rusqlite::{Connection, OptionalExtension, Result, Row, Transaction, TransactionBehavior, params};

use super::super::{Team, score, team};

const HIT_COOLDOWN_MS: i64 = 4_000;
const LIBERATION_POINTS: i64 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RaidState {
    Open,
    Won,
    Lost,
    Cancelled,
}

#[derive(Debug)]
pub(super) struct Raid {
    pub id: i64,
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: Option<u64>,
    pub created_at: i64,
    pub launch_by: i64,
    pub ends_at: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub final_battle: bool,
    pub state: RaidState,
    pub finished_at: Option<i64>,
    pub settled: bool,
}

pub(super) struct NewRaid {
    pub slot: i64,
    pub guild_id: u64,
    pub channel_id: u64,
    pub created_at: i64,
    pub launch_by: i64,
    pub ends_at: i64,
    pub max_hp: i64,
    pub final_battle: bool,
}

fn read_raid(row: &Row<'_>) -> Result<Raid> {
    let state = match row.get_ref("state")?.as_str()? {
        "open" => RaidState::Open,
        "won" => RaidState::Won,
        "lost" => RaidState::Lost,
        "cancelled" => RaidState::Cancelled,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(Raid {
        id: row.get("id")?,
        guild_id: row.get::<_, i64>("guild_id")? as u64,
        channel_id: row.get::<_, i64>("channel_id")? as u64,
        message_id: row.get::<_, Option<i64>>("message_id")?.map(|id| id as u64),
        created_at: row.get("created_at")?,
        launch_by: row.get("launch_by")?,
        ends_at: row.get("ends_at")?,
        hp: row.get("hp")?,
        max_hp: row.get("max_hp")?,
        final_battle: row.get("final_battle")?,
        state,
        finished_at: row.get("finished_at")?,
        settled: row.get("settled")?,
    })
}

pub(super) fn get(conn: &Connection, id: i64) -> Result<Option<Raid>> {
    conn.query_row("SELECT * FROM dd_raids WHERE id = ?1", [id], read_raid)
        .optional()
}

pub(super) fn current(conn: &Connection) -> Result<Option<Raid>> {
    conn.query_row("SELECT * FROM dd_raids WHERE state = 'open'", [], read_raid)
        .optional()
}

pub(super) fn scheduled(conn: &Connection, slot: i64, final_battle: bool) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dd_raids WHERE slot = ?1 AND final_battle = ?2)",
        params![slot, final_battle],
        |row| row.get(0),
    )
}

pub(super) fn reserve(conn: &Connection, raid: NewRaid) -> Result<Option<Raid>> {
    conn.query_row(
        "INSERT INTO dd_raids (slot, guild_id, channel_id, created_at, launch_by, ends_at, hp, max_hp, final_battle)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8) ON CONFLICT DO NOTHING RETURNING *",
        params![
            raid.slot,
            raid.guild_id as i64,
            raid.channel_id as i64,
            raid.created_at,
            raid.launch_by,
            raid.ends_at,
            raid.max_hp,
            raid.final_battle
        ],
        read_raid,
    )
    .optional()
}

pub(super) fn attach_message(conn: &Connection, id: i64, message_id: u64) -> Result<()> {
    conn.execute(
        "UPDATE dd_raids SET message_id = ?2 WHERE id = ?1 AND message_id IS NULL AND state = 'open'",
        params![id, message_id as i64],
    )?;
    Ok(())
}

pub(super) fn close_open(conn: &Connection, id: i64, now: i64, cancel: bool) -> Result<()> {
    conn.execute(
        "UPDATE dd_raids
         SET state = CASE WHEN ?3 OR message_id IS NULL THEN 'cancelled' ELSE 'lost' END,
             finished_at = CASE WHEN ?3 THEN ?2 ELSE MIN(ends_at, ?2) END
         WHERE id = ?1 AND state = 'open'",
        params![id, now, cancel],
    )?;
    Ok(())
}

pub(super) fn unreported(conn: &Connection) -> Result<Vec<Raid>> {
    let mut stmt =
        conn.prepare("SELECT * FROM dd_raids WHERE state <> 'open' AND reported = 0 ORDER BY finished_at, id")?;
    stmt.query_map([], read_raid)?.collect()
}

pub(super) fn mark_reported(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("UPDATE dd_raids SET reported = 1 WHERE id = ?1 AND settled = 1", [id])?;
    Ok(())
}

pub(super) fn max_hp(active: usize, final_battle: bool) -> i64 {
    let active = i64::try_from(active).unwrap_or(i64::MAX);
    let regular = active.saturating_mul(65).saturating_add(140);
    if final_battle {
        regular.saturating_mul(16).max(8_000)
    } else {
        regular
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Hit,
    Power,
}

pub(super) struct Press<'a> {
    pub raid_id: i64,
    pub user_id: u64,
    pub name: &'a str,
    pub now_ms: i64,
    pub action: Action,
    pub boosted: bool,
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum HitResult {
    Applied { damage: i64 },
    Cooldown { seconds: i64 },
    PowerUsed,
    Closed,
}

#[derive(Clone, Debug)]
pub(super) struct Hitter {
    pub user_id: u64,
    pub name: String,
    pub team: Team,
    pub damage: i64,
}

fn read_team(row: &Row<'_>, index: usize) -> Result<Team> {
    let key = row.get_ref(index)?.as_str()?;
    Team::from_key(key).ok_or(rusqlite::Error::InvalidQuery)
}

fn team_counts(conn: &Connection, query: &str, args: impl rusqlite::Params) -> Result<[(Team, i64); 4]> {
    let mut counts = Team::ALL.map(|team| (team, 0));
    let mut stmt = conn.prepare(query)?;
    for row in stmt.query_map(args, |row| Ok((read_team(row, 0)?, row.get::<_, i64>(1)?)))? {
        let (team, count) = row?;
        if let Some((_, total)) = counts.iter_mut().find(|(key, _)| *key == team) {
            *total = count;
        }
    }
    Ok(counts)
}

fn team_for_hitter(conn: &Connection, user: u64, now: i64) -> Result<Team> {
    if let Some(team) = team::of(conn, user)? {
        return Ok(team);
    }
    let counts = team_counts(conn, "SELECT team, COUNT(*) FROM dd_team GROUP BY team", [])?;
    let team = counts
        .into_iter()
        .min_by_key(|&(_, count)| count)
        .map_or(Team::Avengers, |(team, _)| team);
    team::set(conn, user, team, now)?;
    Ok(team)
}

fn has_team_bonus(conn: &Connection, raid_id: i64, team: Team, new_hitter: bool) -> Result<bool> {
    let mut counts = team_counts(
        conn,
        "SELECT team, COUNT(*) FROM dd_raid_hitters WHERE raid_id = ?1 GROUP BY team",
        [raid_id],
    )?;
    if new_hitter && let Some((_, count)) = counts.iter_mut().find(|(key, _)| *key == team) {
        *count += 1;
    }
    let total = counts
        .iter()
        .find(|&&(key, _)| key == team)
        .map_or(0, |&(_, count)| count);
    Ok(counts.into_iter().all(|(key, count)| key == team || count < total))
}

pub(super) fn hit(conn: &Connection, press: Press<'_>) -> Result<HitResult> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let now = press.now_ms.div_euclid(1_000);
    let Some(raid) = get(&tx, press.raid_id)? else {
        return Ok(HitResult::Closed);
    };
    if raid.state != RaidState::Open
        || raid.ends_at <= now
        || raid.guild_id != press.guild_id
        || raid.channel_id != press.channel_id
        || raid.message_id.is_some_and(|id| id != press.message_id)
    {
        return Ok(HitResult::Closed);
    }

    let existing = tx
        .query_row(
            "SELECT team, last_hit_ms, power_used FROM dd_raid_hitters WHERE raid_id = ?1 AND user_id = ?2",
            params![raid.id, press.user_id as i64],
            |row| {
                Ok((
                    read_team(row, 0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    match (press.action, existing) {
        (Action::Hit, Some((_, Some(last_hit_ms), _))) => {
            let remaining = last_hit_ms.saturating_add(HIT_COOLDOWN_MS).saturating_sub(press.now_ms);
            if remaining > 0 {
                return Ok(HitResult::Cooldown {
                    seconds: 1 + (remaining - 1) / 1_000,
                });
            }
        }
        (Action::Power, Some((_, _, true))) => return Ok(HitResult::PowerUsed),
        _ => (),
    }

    let team = match existing {
        Some((team, _, _)) => team,
        None => team_for_hitter(&tx, press.user_id, now)?,
    };
    let base_damage = match (press.action, press.boosted) {
        (Action::Hit, _) => 20,
        (Action::Power, false) => 100,
        (Action::Power, true) => 140,
    };
    let bonus = if has_team_bonus(&tx, raid.id, team, existing.is_none())? {
        base_damage / 10
    } else {
        0
    };
    let damage = raid.hp.min(base_damage + bonus);

    tx.execute(
        "INSERT INTO dd_raid_hitters (raid_id, user_id, name, team, damage, last_hit_ms, power_used)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (raid_id, user_id) DO UPDATE SET
             name = excluded.name,
             damage = dd_raid_hitters.damage + excluded.damage,
             last_hit_ms = COALESCE(excluded.last_hit_ms, dd_raid_hitters.last_hit_ms),
             power_used = dd_raid_hitters.power_used OR excluded.power_used",
        params![
            raid.id,
            press.user_id as i64,
            press.name,
            team.key(),
            damage,
            matches!(press.action, Action::Hit).then_some(press.now_ms),
            matches!(press.action, Action::Power)
        ],
    )?;
    tx.execute(
        "UPDATE dd_raids SET hp = hp - ?2, message_id = ?3,
             state = CASE WHEN hp = ?2 THEN 'won' ELSE state END,
             finished_at = CASE WHEN hp = ?2 THEN ?4 ELSE NULL END
         WHERE id = ?1",
        params![raid.id, damage, press.message_id as i64, now],
    )?;
    tx.commit()?;
    Ok(HitResult::Applied { damage })
}

fn hitters(conn: &Connection, raid_id: i64, limit: i64) -> Result<Vec<Hitter>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, name, team, damage FROM dd_raid_hitters
         WHERE raid_id = ?1 ORDER BY damage DESC, user_id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![raid_id, limit], |row| {
        Ok(Hitter {
            user_id: row.get::<_, i64>(0)? as u64,
            name: row.get(1)?,
            team: read_team(row, 2)?,
            damage: row.get(3)?,
        })
    })?;
    rows.collect()
}

pub(super) fn top(conn: &Connection, raid_id: i64) -> Result<Vec<Hitter>> {
    hitters(conn, raid_id, 5)
}

pub(super) fn settle(conn: &Connection, raid_id: i64, liberated: bool) -> Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let Some(raid) = get(&tx, raid_id)? else {
        return Ok(());
    };
    let Some(ts) = raid.finished_at else {
        return Ok(());
    };
    let award_liberation = liberated && raid.state == RaidState::Won;
    let award_damage = !raid.settled && (raid.state == RaidState::Won || raid.final_battle);

    if award_damage || award_liberation {
        let kind = if raid.final_battle {
            score::Kind::Final
        } else {
            score::Kind::Damage
        };
        for hitter in hitters(&tx, raid.id, -1)? {
            if award_damage {
                let amount = if raid.final_battle {
                    hitter.damage.saturating_mul(2)
                } else {
                    hitter.damage
                };
                score::add(
                    &tx,
                    hitter.user_id,
                    hitter.team,
                    kind,
                    amount,
                    ts,
                    &format!("raid:{}:{}:{}", raid.id, kind.key(), hitter.user_id),
                )?;
            }
            if award_liberation {
                score::add(
                    &tx,
                    hitter.user_id,
                    hitter.team,
                    score::Kind::Liberation,
                    LIBERATION_POINTS,
                    ts,
                    &format!("raid:{}:liberation:{}", raid.id, hitter.user_id),
                )?;
            }
        }
    }
    if !raid.settled {
        tx.execute("UPDATE dd_raids SET settled = 1 WHERE id = ?1", [raid_id])?;
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::doomsday::{init, memory};

    const GUILD_ID: u64 = 100;
    const CHANNEL_ID: u64 = 200;
    const MESSAGE_ID: u64 = 300;
    const START: i64 = 1_000;
    const END: i64 = START + 360;

    fn draft(slot: i64, hp: i64, final_battle: bool) -> NewRaid {
        NewRaid {
            slot,
            guild_id: GUILD_ID,
            channel_id: CHANNEL_ID,
            created_at: START,
            launch_by: START + 60,
            ends_at: END,
            max_hp: hp,
            final_battle,
        }
    }

    fn press(raid_id: i64, user_id: u64, delay_ms: i64, action: Action) -> Press<'static> {
        Press {
            raid_id,
            user_id,
            name: "Fighter",
            now_ms: START * 1_000 + delay_ms,
            action,
            boosted: false,
            guild_id: GUILD_ID,
            channel_id: CHANNEL_ID,
            message_id: MESSAGE_ID,
        }
    }

    #[test]
    fn hp_scales_from_quiet_to_busy_and_final_raises_the_stakes() {
        let quiet = max_hp(0, false);
        assert!(quiet > 0 && quiet <= 154);
        assert!(max_hp(1, false) > quiet);
        assert!(max_hp(20, false) > max_hp(10, false));
        assert!(max_hp(20, true) >= 10 * max_hp(20, false));
        assert!(max_hp(0, true) > 10 * quiet);
    }

    #[test]
    fn hit_cooldown_is_per_user_and_power_is_independent_and_single_use() {
        let conn = memory();
        let raid_id = reserve(&conn, draft(START, 5_000, false)).unwrap().unwrap().id;
        team::set(&conn, 1, Team::Avengers, START).unwrap();
        team::set(&conn, 2, Team::Avengers, START).unwrap();

        assert_eq!(
            hit(&conn, press(raid_id, 1, 800, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 1_000, Action::Hit)).unwrap(),
            HitResult::Cooldown { seconds: 4 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 2, 1_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 4_799, Action::Hit)).unwrap(),
            HitResult::Cooldown { seconds: 1 }
        );
        let boosted = Press {
            boosted: true,
            ..press(raid_id, 1, 4_799, Action::Power)
        };
        assert_eq!(hit(&conn, boosted).unwrap(), HitResult::Applied { damage: 154 });
        assert_eq!(
            hit(&conn, press(raid_id, 1, 4_800, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 60_000, Action::Power)).unwrap(),
            HitResult::PowerUsed
        );
        assert_eq!(
            hit(&conn, press(raid_id, 2, 60_000, Action::Power)).unwrap(),
            HitResult::Applied { damage: 110 }
        );
        assert_eq!(get(&conn, raid_id).unwrap().unwrap().hp, 4_670);
    }

    #[test]
    fn only_the_unique_leader_by_distinct_hitters_gets_the_team_bonus() {
        let conn = memory();
        let raid_id = reserve(&conn, draft(START, 1_000, false)).unwrap().unwrap().id;
        team::set(&conn, 1, Team::Avengers, START).unwrap();
        team::set(&conn, 2, Team::XMen, START).unwrap();
        team::set(&conn, 3, Team::XMen, START).unwrap();

        assert_eq!(
            hit(&conn, press(raid_id, 1, 0, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 4_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 2, 4_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 20 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 8_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 20 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 3, 8_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 2, 8_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 12_000, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 20 }
        );
    }

    #[test]
    fn an_undealt_hitter_joins_the_smallest_team_and_top_is_limited() {
        let conn = memory();
        let raid_id = reserve(&conn, draft(START, 1_000, false)).unwrap().unwrap().id;
        team::set(&conn, 1, Team::Avengers, START).unwrap();
        team::set(&conn, 2, Team::XMen, START).unwrap();
        team::set(&conn, 3, Team::FantasticFour, START).unwrap();
        for user in 1..=6 {
            hit(&conn, press(raid_id, user, 0, Action::Hit)).unwrap();
        }
        assert_eq!(team::of(&conn, 4).unwrap(), Some(Team::Thunderbolts));
        assert_eq!(team::of(&conn, 1).unwrap(), Some(Team::Avengers));
        assert_eq!(top(&conn, raid_id).unwrap().len(), 5);
    }

    #[test]
    fn restart_resumes_open_raid_and_applies_winning_and_liberation_score_once() {
        let conn = memory();
        let id = reserve(&conn, draft(START, 50, false)).unwrap().unwrap().id;
        assert_eq!(
            hit(&conn, press(id, 1, 0, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        init(&conn).unwrap();

        let current = current(&conn).unwrap().unwrap();
        assert_eq!(current.id, id);
        assert_eq!(current.launch_by, START + 60);
        assert_eq!(current.hp, 28);
        assert_eq!(current.message_id, Some(MESSAGE_ID));
        assert_eq!(
            hit(&conn, press(id, 1, 1_000, Action::Hit)).unwrap(),
            HitResult::Cooldown { seconds: 3 }
        );
        assert_eq!(
            hit(&conn, press(id, 1, 1_000, Action::Power)).unwrap(),
            HitResult::Applied { damage: 28 }
        );
        assert_eq!(
            hit(&conn, press(id, 2, 1_000, Action::Power)).unwrap(),
            HitResult::Closed
        );
        assert_eq!(unreported(&conn).unwrap()[0].state, RaidState::Won);
        settle(&conn, id, false).unwrap();
        init(&conn).unwrap();
        settle(&conn, id, true).unwrap();
        settle(&conn, id, true).unwrap();
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Damage), 5).unwrap(),
            vec![(1, 50)]
        );
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Liberation), 5).unwrap(),
            vec![(1, LIBERATION_POINTS)]
        );
        mark_reported(&conn, id).unwrap();
        assert!(unreported(&conn).unwrap().is_empty());
        assert!(reserve(&conn, draft(START, 50, false)).unwrap().is_none());
        assert!(scheduled(&conn, START, false).unwrap());
    }

    #[test]
    fn dropped_posts_cancel_and_only_final_damage_scores_on_timeout() {
        let conn = memory();
        let no_post = reserve(&conn, draft(START, 1_000, false)).unwrap().unwrap().id;
        assert!(reserve(&conn, draft(START + 1, 1_000, false)).unwrap().is_none());
        let wrong_guild = Press {
            guild_id: GUILD_ID + 1,
            ..press(no_post, 1, 0, Action::Power)
        };
        assert_eq!(hit(&conn, wrong_guild).unwrap(), HitResult::Closed);
        close_open(&conn, no_post, END, false).unwrap();
        assert_eq!(get(&conn, no_post).unwrap().unwrap().state, RaidState::Cancelled);

        for final_battle in [false, true] {
            let id = reserve(&conn, draft(START + 1, 1_000, final_battle))
                .unwrap()
                .unwrap()
                .id;
            attach_message(&conn, id, MESSAGE_ID).unwrap();
            let wrong_message = Press {
                message_id: MESSAGE_ID + 1,
                ..press(id, 1, 0, Action::Power)
            };
            assert_eq!(hit(&conn, wrong_message).unwrap(), HitResult::Closed);
            assert_eq!(
                hit(&conn, press(id, 1, 0, Action::Hit)).unwrap(),
                HitResult::Applied { damage: 22 }
            );
            let at_deadline = press(id, 1, (END - START) * 1_000, Action::Power);
            assert_eq!(hit(&conn, at_deadline).unwrap(), HitResult::Closed);
            init(&conn).unwrap();
            close_open(&conn, id, END + 600, false).unwrap();
            let lost = get(&conn, id).unwrap().unwrap();
            assert_eq!(lost.state, RaidState::Lost);
            assert_eq!(lost.finished_at, Some(END));
            settle(&conn, id, true).unwrap();
        }
        assert!(
            score::top_members(&conn, Some(score::Kind::Damage), 5)
                .unwrap()
                .is_empty()
        );
        assert!(
            score::top_members(&conn, Some(score::Kind::Liberation), 5)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Final), 5).unwrap(),
            vec![(1, 44)]
        );
    }

    #[test]
    fn switching_off_during_the_final_keeps_damage_already_dealt() {
        let conn = memory();
        let raid = reserve(&conn, draft(0, 8_000, true)).unwrap().unwrap();
        assert_eq!(
            hit(&conn, press(raid.id, 1, 0, Action::Hit)).unwrap(),
            HitResult::Applied { damage: 22 }
        );
        close_open(&conn, raid.id, START + 120, true).unwrap();
        settle(&conn, raid.id, false).unwrap();
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Final), 5).unwrap(),
            vec![(1, 44)]
        );
    }
}
