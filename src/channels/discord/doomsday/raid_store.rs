//! Raid state, combat, and scoring. Network operations happen after committing SQLite changes.

use std::{collections::BTreeMap, fmt::Write as _};

use rusqlite::{Connection, OptionalExtension, Result, Row, Transaction, TransactionBehavior, params};

use super::super::{art, entry, score, squad};

const HIT_COOLDOWN_MS: i64 = 4_000;
const COMBO_WINDOW_MS: i64 = 10_000;
const DAMAGE_CAP: i64 = 150;
const RAID_WON_POINTS: i64 = 60;
const RAID_LOST_POINTS: i64 = 20;
const LIBERATION_POINTS: i64 = 50;
pub(super) const FINAL_CAP: i64 = 500;
pub(super) const SQUAD_BONUS: i64 = 300;

/// Preserve raid history from before squads opened. Those strikes count as solo.
pub(super) fn migrate(conn: &Connection) -> Result<()> {
    let legacy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('dd_raid_hitters') WHERE name = 'team')",
        [],
        |row| row.get(0),
    )?;
    if legacy {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "INSERT INTO dd_raid_strikes (raid_id, user_id, damage)
             SELECT raid_id, user_id, damage FROM dd_raid_hitters;
             ALTER TABLE dd_raid_hitters DROP COLUMN team;
             ALTER TABLE dd_raid_hitters ADD COLUMN liberation_squad_id INTEGER;",
        )?;
        tx.commit()?;
    }
    Ok(())
}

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

/// Point an open raid at a re-posted card. False if the raid is no longer open
/// or its card is not `old` any more.
pub(super) fn move_message(conn: &Connection, id: i64, old: u64, new: u64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE dd_raids SET message_id = ?3 WHERE id = ?1 AND message_id = ?2 AND state = 'open'",
        params![id, old as i64, new as i64],
    )?;
    Ok(n == 1)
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
    let regular = active.saturating_mul(200).saturating_add(300);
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
    Applied { damage: i64, combo: bool },
    Cooldown { seconds: i64 },
    PowerUsed,
    Closed,
}

#[derive(Clone, Debug)]
pub(super) struct Hitter {
    pub user_id: u64,
    pub name: String,
    pub squad: Option<art::SquadBadge>,
    pub damage: i64,
}

fn has_combo(conn: &Connection, press: &Press<'_>, squad_id: Option<i64>) -> Result<bool> {
    let Some(squad_id) = squad_id else { return Ok(false) };
    conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM dd_raid_strikes AS s JOIN dd_squad_member AS m USING (user_id, squad_id)
             WHERE s.raid_id = ?1 AND s.squad_id = ?2 AND s.user_id <> ?3
               AND s.at_ms BETWEEN ?4 AND ?5 AND s.at_ms >= m.joined_ts * 1000
         )",
        params![
            press.raid_id,
            squad_id,
            press.user_id as i64,
            press.now_ms.saturating_sub(COMBO_WINDOW_MS),
            press.now_ms
        ],
        |row| row.get(0),
    )
}

pub(super) fn hit(conn: &Connection, press: Press<'_>, squads_enabled: bool) -> Result<HitResult> {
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
            "SELECT last_hit_ms, power_used FROM dd_raid_hitters WHERE raid_id = ?1 AND user_id = ?2",
            params![raid.id, press.user_id as i64],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?;
    match (press.action, existing) {
        (Action::Hit, Some((Some(last_hit_ms), _))) => {
            let remaining = last_hit_ms.saturating_add(HIT_COOLDOWN_MS).saturating_sub(press.now_ms);
            if remaining > 0 {
                return Ok(HitResult::Cooldown {
                    seconds: 1 + (remaining - 1) / 1_000,
                });
            }
        }
        (Action::Power, Some((_, true))) => return Ok(HitResult::PowerUsed),
        _ => (),
    }

    let squad_id = squad::playing_id(&tx, press.user_id, squads_enabled)?;
    let base_damage = match (press.action, press.boosted) {
        (Action::Hit, _) => 20,
        (Action::Power, false) => 100,
        (Action::Power, true) => 140,
    };
    let combo = has_combo(&tx, &press, squad_id)?;
    let bonus = if combo { base_damage / 10 } else { 0 };
    let damage = raid.hp.min(base_damage + bonus);

    tx.execute(
        "INSERT INTO dd_raid_hitters (raid_id, user_id, name, damage, last_hit_ms, power_used)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (raid_id, user_id) DO UPDATE SET
             name = excluded.name,
             damage = dd_raid_hitters.damage + excluded.damage,
             last_hit_ms = COALESCE(excluded.last_hit_ms, dd_raid_hitters.last_hit_ms),
             power_used = dd_raid_hitters.power_used OR excluded.power_used",
        params![
            raid.id,
            press.user_id as i64,
            press.name,
            damage,
            matches!(press.action, Action::Hit).then_some(press.now_ms),
            matches!(press.action, Action::Power)
        ],
    )?;
    tx.execute(
        "INSERT INTO dd_raid_strikes (raid_id, user_id, squad_id, at_ms, damage) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![raid.id, press.user_id as i64, squad_id, press.now_ms, damage],
    )?;
    tx.execute(
        "UPDATE dd_raids SET hp = hp - ?2, message_id = ?3,
             state = CASE WHEN hp = ?2 THEN 'won' ELSE state END,
             finished_at = CASE WHEN hp = ?2 THEN ?4 ELSE NULL END
         WHERE id = ?1",
        params![raid.id, damage, press.message_id as i64, now],
    )?;
    if squads_enabled && damage == raid.hp {
        capture_liberation_squads(&tx, raid.id)?;
    }
    tx.commit()?;
    Ok(HitResult::Applied { damage, combo })
}

pub(super) fn top(conn: &Connection, raid_id: i64, squads_enabled: bool) -> Result<Vec<Hitter>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, name, damage FROM dd_raid_hitters
         WHERE raid_id = ?1 ORDER BY damage DESC, user_id LIMIT 5",
    )?;
    let rows = stmt.query_map([raid_id], |row| {
        let user_id = row.get::<_, i64>(0)? as u64;
        Ok(Hitter {
            user_id,
            name: row.get(1)?,
            squad: entry::member_badge(conn, user_id, squads_enabled)?,
            damage: row.get(2)?,
        })
    })?;
    rows.collect()
}

fn capture_liberation_squads(conn: &Connection, raid_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE dd_raid_hitters AS h SET liberation_squad_id =
             (SELECT m.squad_id FROM dd_squad_member AS m WHERE m.user_id = h.user_id)
         WHERE h.raid_id = ?1",
        [raid_id],
    )?;
    Ok(())
}

fn award_damage(conn: &Connection, raid: &Raid, ts: i64) -> Result<()> {
    let kind = if raid.final_battle {
        score::Kind::Final
    } else {
        score::Kind::Damage
    };
    let mut stmt = conn.prepare(
        "SELECT user_id, squad_id, damage FROM dd_raid_strikes WHERE raid_id = ?1
         ORDER BY user_id, at_ms, id",
    )?;
    let strikes = stmt.query_map([raid.id], |row| {
        Ok((
            row.get::<_, i64>(0)? as u64,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    // Spend each user's cap in strike order before grouping by squad. A swap
    // mid-fight cannot reset the cap or move earlier strikes to the new squad.
    let mut user_in_progress = None;
    let mut remaining = 0;
    let mut credits = BTreeMap::new();
    for strike in strikes {
        let (user, squad, damage) = strike?;
        if user_in_progress != Some(user) {
            user_in_progress = Some(user);
            remaining = if raid.final_battle {
                FINAL_CAP
            } else {
                let used = score::daily_cap_used(conn, user, ts)?;
                DAMAGE_CAP.min(score::DAILY_CAP.saturating_sub(used).max(0))
            };
        }
        let points = if raid.final_battle {
            damage.saturating_mul(2)
        } else {
            damage
        }
        .min(remaining);
        *credits.entry((user, squad)).or_insert(0) += points;
        remaining -= points;
    }
    for ((user, squad), points) in credits {
        let mut dedupe = format!("raid:{}:{}:{user}", raid.id, kind.key());
        if let Some(squad_id) = squad {
            let _ = write!(dedupe, ":{squad_id}");
        }
        score::add(conn, user, squad, kind, points, ts, &dedupe)?;
    }
    Ok(())
}

fn award_outcome(conn: &Connection, raid_id: i64, points: i64, ts: i64) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT user_id, squad_id FROM (
             SELECT user_id, squad_id,
                    ROW_NUMBER() OVER (PARTITION BY user_id ORDER BY at_ms DESC, id DESC) AS recent
             FROM dd_raid_strikes WHERE raid_id = ?1
         ) WHERE recent = 1",
    )?;
    let hitters = stmt.query_map([raid_id], |row| {
        Ok((row.get::<_, i64>(0)? as u64, row.get(1)?))
    })?;
    for hitter in hitters {
        let (user, squad_id) = hitter?;
        score::add(
            conn,
            user,
            squad_id,
            score::Kind::RaidOutcome,
            points,
            ts,
            &format!("raid:{raid_id}:raid_outcome:{user}"),
        )?;
    }
    Ok(())
}

fn award_final_bonus(conn: &Connection, raid_id: i64, ts: i64) -> Result<()> {
    let winner = conn
        .query_row(
            "SELECT s.id FROM dd_score p JOIN dd_squad s ON s.id = p.squad_id
             WHERE p.dedupe GLOB ?1 AND s.dissolved_ts IS NULL
             GROUP BY s.id HAVING SUM(p.amount) > 0 ORDER BY SUM(p.amount) DESC, s.id LIMIT 1",
            [format!("raid:{raid_id}:final:*")],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(squad_id) = winner {
        score::add(
            conn,
            0,
            Some(squad_id),
            score::Kind::SquadBonus,
            SQUAD_BONUS,
            ts,
            &format!("raid:{raid_id}:squad_bonus"),
        )?;
    }
    Ok(())
}

pub(super) fn final_bonus_squad(conn: &Connection, raid_id: i64) -> Result<Option<String>> {
    conn.query_row(
        "SELECT s.name FROM dd_score p JOIN dd_squad s ON s.id = p.squad_id WHERE p.dedupe = ?1",
        [format!("raid:{raid_id}:squad_bonus")],
        |row| row.get(0),
    )
    .optional()
}

pub(super) fn settle(conn: &Connection, raid_id: i64, liberated: bool, squads_enabled: bool) -> Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let Some(raid) = get(&tx, raid_id)? else {
        return Ok(());
    };
    let Some(ts) = raid.finished_at else {
        return Ok(());
    };
    if !raid.settled {
        if raid.final_battle {
            award_damage(&tx, &raid, ts)?;
            if squads_enabled && matches!(raid.state, RaidState::Won | RaidState::Lost) {
                award_final_bonus(&tx, raid_id, ts)?;
            }
        } else if matches!(raid.state, RaidState::Won | RaidState::Lost) {
            award_damage(&tx, &raid, ts)?;
            let points = if raid.state == RaidState::Won {
                RAID_WON_POINTS
            } else {
                RAID_LOST_POINTS
            };
            award_outcome(&tx, raid_id, points, ts)?;
        }
    }
    if liberated && raid.state == RaidState::Won {
        let mut stmt = tx.prepare("SELECT user_id, liberation_squad_id FROM dd_raid_hitters WHERE raid_id = ?1")?;
        let hitters = stmt.query_map([raid.id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?))
        })?;
        for hitter in hitters {
            let (user, squad_id) = hitter?;
            score::add(
                &tx,
                user as u64,
                squad_id,
                score::Kind::Liberation,
                LIBERATION_POINTS,
                ts,
                &format!("raid:{raid_id}:liberation:{user}"),
            )?;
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

    fn hit(conn: &Connection, press: Press<'_>) -> Result<HitResult> {
        super::hit(conn, press, true)
    }

    fn settle(conn: &Connection, raid: i64, liberated: bool) -> Result<()> {
        super::settle(conn, raid, liberated, true)
    }

    fn planned_raid(slot: i64, hp: i64, final_battle: bool) -> NewRaid {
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

    fn applied(damage: i64, combo: bool) -> HitResult {
        HitResult::Applied { damage, combo }
    }

    fn join_squad(conn: &mut Connection, inviter: u64, user: u64, now: i64) {
        let invite = squad::invite(conn, inviter, user, 5, now).unwrap();
        squad::respond(conn, user, invite, true, 5, now).unwrap();
    }

    #[test]
    fn a_bumped_card_moves_only_from_the_current_open_card() {
        let conn = crate::channels::discord::doomsday::memory();
        let raid = reserve(&conn, planned_raid(START, 1_000, false)).unwrap().unwrap().id;
        attach_message(&conn, raid, 10).unwrap();
        assert!(!move_message(&conn, raid, 99, 11).unwrap());
        assert!(move_message(&conn, raid, 10, 11).unwrap());
        assert_eq!(get(&conn, raid).unwrap().unwrap().message_id, Some(11));
        close_open(&conn, raid, START + 400, false).unwrap();
        assert!(!move_message(&conn, raid, 11, 12).unwrap());
    }

    #[test]
    fn hp_scales_from_quiet_to_busy_and_final_raises_the_stakes() {
        let quiet = max_hp(0, false);
        assert_eq!(quiet, 300);
        assert!(max_hp(1, false) > quiet);
        assert!(max_hp(20, false) > max_hp(10, false));
        assert!(max_hp(20, true) >= 10 * max_hp(20, false));
        assert!(max_hp(0, true) > 10 * quiet);
    }

    #[test]
    fn hit_cooldown_is_per_user_and_power_is_independent_and_single_use() {
        let conn = memory();
        let raid_id = reserve(&conn, planned_raid(START, 5_000, false)).unwrap().unwrap().id;

        assert_eq!(
            hit(&conn, press(raid_id, 1, 800, Action::Hit)).unwrap(),
            applied(20, false)
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 1_000, Action::Hit)).unwrap(),
            HitResult::Cooldown { seconds: 4 }
        );
        assert_eq!(
            hit(&conn, press(raid_id, 2, 1_000, Action::Hit)).unwrap(),
            applied(20, false)
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 4_799, Action::Hit)).unwrap(),
            HitResult::Cooldown { seconds: 1 }
        );
        let boosted = Press {
            boosted: true,
            ..press(raid_id, 1, 4_799, Action::Power)
        };
        assert_eq!(hit(&conn, boosted).unwrap(), applied(140, false));
        assert_eq!(
            hit(&conn, press(raid_id, 1, 4_800, Action::Hit)).unwrap(),
            applied(20, false)
        );
        assert_eq!(
            hit(&conn, press(raid_id, 1, 60_000, Action::Power)).unwrap(),
            HitResult::PowerUsed
        );
        assert_eq!(
            hit(&conn, press(raid_id, 2, 60_000, Action::Power)).unwrap(),
            applied(100, false)
        );
        assert_eq!(get(&conn, raid_id).unwrap().unwrap().hp, 4_700);
    }

    #[test]
    fn combo_requires_a_distinct_current_squadmate_with_a_hit_in_the_last_ten_seconds() {
        let mut conn = memory();
        let raid = reserve(&conn, planned_raid(START, 1_000, false)).unwrap().unwrap().id;
        let squad = squad::create(&mut conn, 1, "Chai Crew", START).unwrap();
        join_squad(&mut conn, 1, 2, START);

        for (user, time, action, expected) in [
            (1, 0, Action::Hit, applied(20, false)),
            (1, 4_000, Action::Hit, applied(20, false)),
            (3, 4_000, Action::Hit, applied(20, false)),
            (2, 5_000, Action::Hit, applied(22, true)),
            (1, 15_000, Action::Power, applied(110, true)),
            (2, 25_001, Action::Hit, applied(20, false)),
        ] {
            assert_eq!(hit(&conn, press(raid, user, time, action)).unwrap(), expected);
        }

        // Rejoining doesn't reuse a strike from an earlier stint in the same squad.
        squad::leave(&mut conn, 2, squad.id, START + 26).unwrap();
        join_squad(&mut conn, 1, 2, START + 27);
        assert_eq!(
            hit(&conn, press(raid, 1, 28_000, Action::Hit)).unwrap(),
            applied(20, false)
        );
        assert_eq!(
            hit(&conn, press(raid, 2, 30_000, Action::Hit)).unwrap(),
            applied(22, true)
        );
    }

    #[test]
    fn raid_scores_split_at_membership_changes_even_if_settled_after_leaving() {
        let mut conn = memory();
        let raid = reserve(&conn, planned_raid(START, 170, false)).unwrap().unwrap().id;
        let squad = squad::create(&mut conn, 2, "Chai Crew", START).unwrap();
        assert_eq!(hit(&conn, press(raid, 1, 0, Action::Hit)).unwrap(), applied(20, false));

        join_squad(&mut conn, 2, 1, START + 1);
        assert_eq!(
            hit(&conn, press(raid, 1, 4_000, Action::Hit)).unwrap(),
            applied(20, false)
        );
        assert_eq!(
            hit(&conn, press(raid, 2, 5_000, Action::Power)).unwrap(),
            applied(110, true)
        );
        assert_eq!(
            hit(&conn, press(raid, 2, 6_000, Action::Hit)).unwrap(),
            applied(20, true)
        );

        squad::leave(&mut conn, 1, squad.id, START + 7).unwrap();
        settle(&conn, raid, true).unwrap();
        settle(&conn, raid, true).unwrap();
        assert_eq!(score::member_total(&conn, 1).unwrap(), 150);
        assert_eq!(score::member_total(&conn, 2).unwrap(), 240);
        let totals = score::squad_totals(&conn).unwrap();
        assert_eq!((totals[0].0.id, totals[0].1), (squad.id, 370));
    }

    #[test]
    fn doomsday_raid_uses_uncapped_hp_damage_and_personal_score_caps_even_on_a_loss() {
        let mut conn = memory();
        let raid = reserve(&conn, planned_raid(START, 500, false)).unwrap().unwrap().id;
        let squad = squad::create(&mut conn, 2, "Chai Crew", START).unwrap();
        score::add(&conn, 2, Some(squad.id), score::Kind::StoneHeld, 560, START, "before-raid").unwrap();

        assert_eq!(hit(&conn, press(raid, 1, 0, Action::Power)).unwrap(), applied(100, false));
        assert_eq!(hit(&conn, press(raid, 1, 1_000, Action::Hit)).unwrap(), applied(20, false));
        join_squad(&mut conn, 2, 1, START + 2);
        for delay in [5_000, 9_000, 13_000] {
            assert_eq!(hit(&conn, press(raid, 1, delay, Action::Hit)).unwrap(), applied(20, false));
        }
        assert_eq!(hit(&conn, press(raid, 2, 30_000, Action::Hit)).unwrap(), applied(20, false));
        assert_eq!(get(&conn, raid).unwrap().unwrap().hp, 300);
        close_open(&conn, raid, END, false).unwrap();
        settle(&conn, raid, false).unwrap();
        settle(&conn, raid, false).unwrap();

        assert_eq!(score::paid(&conn, &format!("raid:{raid}:damage:1")).unwrap(), 120);
        assert_eq!(score::paid(&conn, &format!("raid:{raid}:damage:1:{}", squad.id)).unwrap(), 30);
        assert_eq!(score::top_members(&conn, Some(score::Kind::Damage), 5).unwrap(), [(1, 150), (2, 20)]);
        assert_eq!(score::top_members(&conn, Some(score::Kind::RaidOutcome), 5).unwrap(), [(1, 20), (2, 20)]);
        assert_eq!(score::member_total(&conn, 1).unwrap(), 170);
        assert_eq!(score::member_total(&conn, 2).unwrap(), 600);
    }

    #[test]
    fn doomsday_final_doubles_then_caps_per_person_and_credits_one_squad_bonus() {
        let mut conn = memory();
        let first = squad::create(&mut conn, 2, "Chai Crew", START).unwrap();
        let second = squad::create(&mut conn, 3, "Metro Guardians", START).unwrap();
        join_squad(&mut conn, 2, 1, START);
        score::add(&conn, 1, None, score::Kind::Damage, 600, START, "daily-cap").unwrap();
        let raid = reserve(&conn, planned_raid(0, 8_000, true)).unwrap().unwrap().id;
        hit(&conn, press(raid, 1, 0, Action::Power)).unwrap();
        hit(&conn, press(raid, 1, 1_000, Action::Hit)).unwrap();
        squad::leave(&mut conn, 1, first.id, START + 2).unwrap();
        join_squad(&mut conn, 3, 1, START + 3);
        for delay in (5_000..=45_000).step_by(4_000) {
            hit(&conn, press(raid, 1, delay, Action::Hit)).unwrap();
        }
        hit(&conn, press(raid, 3, 50_000, Action::Power)).unwrap();
        assert_eq!(get(&conn, raid).unwrap().unwrap().hp, 7_550);
        close_open(&conn, raid, END, false).unwrap();
        settle(&conn, raid, false).unwrap();
        settle(&conn, raid, false).unwrap();

        assert_eq!(score::top_members(&conn, Some(score::Kind::Final), 5).unwrap(), [(1, 500), (3, 220)]);
        assert_eq!(score::member_total(&conn, 1).unwrap(), 1_100);
        assert_eq!(score::member_total(&conn, 3).unwrap(), 220);
        assert!(score::top_members(&conn, Some(score::Kind::SquadBonus), 5).unwrap().is_empty());
        assert!(score::top_members(&conn, Some(score::Kind::RaidOutcome), 5).unwrap().is_empty());
        assert_eq!(final_bonus_squad(&conn, raid).unwrap().as_deref(), Some("Metro Guardians"));
        assert_eq!(score::squad_totals(&conn).unwrap(), [(second, 780), (first, 240)]);
    }

    #[test]
    fn solo_hitters_remain_solo_and_top_is_limited() {
        let conn = memory();
        let raid = reserve(&conn, planned_raid(START, 1_000, false)).unwrap().unwrap().id;
        for user in 1..=6 {
            assert_eq!(
                hit(&conn, press(raid, user, 0, Action::Hit)).unwrap(),
                applied(20, false)
            );
        }
        let top = top(&conn, raid, false).unwrap();
        assert_eq!(top.len(), 5);
        assert!(top.iter().all(|hitter| hitter.squad.is_none()));
    }

    #[test]
    fn disabling_squads_mid_final_skips_combos_and_the_bonus() {
        let mut conn = memory();
        let squad = squad::create(&mut conn, 1, "Chai Crew", START).unwrap();
        join_squad(&mut conn, 1, 2, START);
        let raid = reserve(&conn, planned_raid(START, 1_000, true)).unwrap().unwrap().id;

        assert_eq!(hit(&conn, press(raid, 1, 0, Action::Hit)).unwrap(), applied(20, false));
        let solo_press = press(raid, 2, 1_000, Action::Hit);
        assert_eq!(super::hit(&conn, solo_press, false).unwrap(), applied(20, false));
        assert!(top(&conn, raid, false).unwrap().iter().all(|hitter| hitter.squad.is_none()));
        close_open(&conn, raid, END, false).unwrap();
        super::settle(&conn, raid, false, false).unwrap();

        assert_eq!(score::top_members(&conn, Some(score::Kind::Final), 5).unwrap(), [(1, 40), (2, 40)]);
        assert_eq!(final_bonus_squad(&conn, raid).unwrap(), None);
        assert_eq!(score::squad_totals(&conn).unwrap(), [(squad, 40)]);
    }

    #[test]
    fn restart_resumes_open_raid_and_applies_winning_and_liberation_score_once() {
        let conn = memory();
        let id = reserve(&conn, planned_raid(START, 50, false)).unwrap().unwrap().id;
        assert_eq!(hit(&conn, press(id, 1, 0, Action::Hit)).unwrap(), applied(20, false));
        init(&conn).unwrap();

        let current = current(&conn).unwrap().unwrap();
        assert_eq!(current.id, id);
        assert_eq!(current.launch_by, START + 60);
        assert_eq!(current.hp, 30);
        assert_eq!(current.message_id, Some(MESSAGE_ID));
        assert_eq!(
            hit(&conn, press(id, 1, 1_000, Action::Hit)).unwrap(),
            HitResult::Cooldown { seconds: 3 }
        );
        assert_eq!(
            hit(&conn, press(id, 1, 1_000, Action::Power)).unwrap(),
            applied(30, false)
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
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::RaidOutcome), 5).unwrap(),
            vec![(1, RAID_WON_POINTS)]
        );
        mark_reported(&conn, id).unwrap();
        assert!(unreported(&conn).unwrap().is_empty());
        assert!(reserve(&conn, planned_raid(START, 50, false)).unwrap().is_none());
        assert!(scheduled(&conn, START, false).unwrap());
    }

    #[test]
    fn legacy_open_raid_migrates_previous_damage_as_solo_once() {
        let conn = memory();
        let raid = reserve(&conn, planned_raid(START, 50, false)).unwrap().unwrap().id;
        conn.execute_batch(
            "ALTER TABLE dd_raid_hitters DROP COLUMN liberation_squad_id;
             ALTER TABLE dd_raid_hitters ADD COLUMN team TEXT NOT NULL DEFAULT 'avengers';",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dd_raid_hitters (raid_id, user_id, name, damage, power_used) VALUES (?1, 1, 'Fighter', 20, 0)",
            [raid],
        )
        .unwrap();
        conn.execute("UPDATE dd_raids SET hp = 30 WHERE id = ?1", [raid])
            .unwrap();

        init(&conn).unwrap();
        init(&conn).unwrap();
        assert_eq!(
            hit(&conn, press(raid, 1, 0, Action::Power)).unwrap(),
            applied(30, false)
        );
        settle(&conn, raid, false).unwrap();
        assert_eq!(score::member_total(&conn, 1).unwrap(), 110);
    }

    #[test]
    fn dropped_posts_cancel_and_posted_raids_settle_on_timeout() {
        let conn = memory();
        let no_post = reserve(&conn, planned_raid(START, 1_000, false)).unwrap().unwrap().id;
        assert!(reserve(&conn, planned_raid(START + 1, 1_000, false)).unwrap().is_none());
        let wrong_guild = Press {
            guild_id: GUILD_ID + 1,
            ..press(no_post, 1, 0, Action::Power)
        };
        assert_eq!(hit(&conn, wrong_guild).unwrap(), HitResult::Closed);
        close_open(&conn, no_post, END, false).unwrap();
        assert_eq!(get(&conn, no_post).unwrap().unwrap().state, RaidState::Cancelled);

        for final_battle in [false, true] {
            let id = reserve(&conn, planned_raid(START + 1, 1_000, final_battle))
                .unwrap()
                .unwrap()
                .id;
            attach_message(&conn, id, MESSAGE_ID).unwrap();
            let wrong_message = Press {
                message_id: MESSAGE_ID + 1,
                ..press(id, 1, 0, Action::Power)
            };
            assert_eq!(hit(&conn, wrong_message).unwrap(), HitResult::Closed);
            assert_eq!(hit(&conn, press(id, 1, 0, Action::Hit)).unwrap(), applied(20, false));
            let at_deadline = press(id, 1, (END - START) * 1_000, Action::Power);
            assert_eq!(hit(&conn, at_deadline).unwrap(), HitResult::Closed);
            init(&conn).unwrap();
            close_open(&conn, id, END + 600, false).unwrap();
            let lost = get(&conn, id).unwrap().unwrap();
            assert_eq!(lost.state, RaidState::Lost);
            assert_eq!(lost.finished_at, Some(END));
            settle(&conn, id, true).unwrap();
        }
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Damage), 5).unwrap(),
            vec![(1, 20)]
        );
        assert!(
            score::top_members(&conn, Some(score::Kind::Liberation), 5)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Final), 5).unwrap(),
            vec![(1, 40)]
        );
    }

    #[test]
    fn switching_off_during_the_final_keeps_damage_already_dealt() {
        let conn = memory();
        let raid = reserve(&conn, planned_raid(0, 8_000, true)).unwrap().unwrap();
        assert_eq!(
            hit(&conn, press(raid.id, 1, 0, Action::Hit)).unwrap(),
            applied(20, false)
        );
        close_open(&conn, raid.id, START + 120, true).unwrap();
        settle(&conn, raid.id, false).unwrap();
        assert_eq!(
            score::top_members(&conn, Some(score::Kind::Final), 5).unwrap(),
            vec![(1, 40)]
        );
    }
}
