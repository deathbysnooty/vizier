//! 31 Dec: the countdown, the results and the titles at midnight IST.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use rusqlite::{Connection, OptionalExtension, Params, params};
use serenity::all::{
    ChannelId, Context, CreateActionRow, CreateAllowedMentions, CreateAttachment, CreateMessage,
    Nonce,
};
use serenity::http::HttpError;

use super::score::Kind;
use super::{art, entry, score};

const BOARD_SIZE: usize = 5;

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_finale_post (
        notice TEXT NOT NULL, channel_id INTEGER NOT NULL,
        PRIMARY KEY (notice, channel_id));
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Opening,
    TenMinutes,
    Results,
}

impl Notice {
    fn key(self) -> &'static str {
        match self {
            Self::Opening => "open",
            Self::TenMinutes => "ten",
            Self::Results => "result",
        }
    }
}

/// A restart catches up with the current stage, without posting an old countdown.
fn due(now: i64, final_at: i64, ends_at: i64) -> Option<Notice> {
    let ten_minutes_at = ends_at.saturating_sub(10 * 60);
    if now >= ends_at {
        Some(Notice::Results)
    } else if now < final_at {
        None
    } else if final_at < ten_minutes_at && now >= ten_minutes_at {
        Some(Notice::TenMinutes)
    } else {
        Some(Notice::Opening)
    }
}

fn pending(conn: &Connection, notice: Notice, channels: Vec<u64>) -> rusqlite::Result<Vec<u64>> {
    let mut stmt = conn.prepare(
        "SELECT EXISTS(SELECT 1 FROM dd_finale_post WHERE notice = ?1 AND channel_id = ?2)",
    )?;
    let mut remaining = Vec::new();
    for id in channels {
        if !stmt.query_row(params![notice.key(), id as i64], |row| {
            row.get::<_, bool>(0)
        })? {
            remaining.push(id);
        }
    }
    Ok(remaining)
}

fn reserve(conn: &Connection, notice: Notice, channel: u64) -> rusqlite::Result<bool> {
    conn.execute(
        "INSERT OR IGNORE INTO dd_finale_post (notice, channel_id) VALUES (?1, ?2)",
        params![notice.key(), channel as i64],
    )
    .map(|rows| rows == 1)
}

fn unreserve(conn: &Connection, notice: Notice, channel: u64) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM dd_finale_post WHERE notice = ?1 AND channel_id = ?2",
        params![notice.key(), channel as i64],
    )?;
    Ok(())
}

/// Called about every 30 s: posts the countdown and, once, the results at
/// `ends_at`.
pub async fn tick(ctx: &Context, now: i64) {
    if !super::enabled() {
        return;
    }
    let (Some(db), Some(notice)) = (super::db(), due(now, super::final_at(), super::ends_at()))
    else {
        return;
    };
    static PUBLISHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_guard) = PUBLISHING.try_lock() else {
        return;
    };
    if let Err(err) = publish(ctx, db, notice).await {
        tracing::warn!(?notice, %err, "doomsday finale: could not prepare or record announcement");
    }
}

async fn publish(
    ctx: &Context,
    db: &parking_lot::Mutex<Connection>,
    notice: Notice,
) -> anyhow::Result<()> {
    let channels = pending(&db.lock(), notice, entry::channels(ctx))?;
    if channels.is_empty() {
        return Ok(());
    }
    let squads_enabled = super::squads_enabled();
    let message = match notice {
        Notice::Opening => CreateMessage::new().content(opening_copy(squads_enabled)),
        Notice::TenMinutes => {
            CreateMessage::new().content("**Final 10 minutes!** Jaldi, get your last hits in.")
        }
        Notice::Results => {
            let results = Results::read(&db.lock(), squads_enabled)?;
            results.message(ctx).await
        }
    }
    .allowed_mentions(CreateAllowedMentions::new())
    .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])]);

    for id in channels {
        // Reserve before sending so a restart cannot duplicate an ambiguous delivery.
        if !reserve(&db.lock(), notice, id)? {
            continue;
        }
        let message = message
            .clone()
            .nonce(Nonce::String(format!("dd{}{id:x}", notice.key())))
            .enforce_nonce(true);
        if let Err(err) = ChannelId::new(id).send_message(&ctx.http, message).await {
            tracing::warn!(channel = id, ?notice, %err, "doomsday finale: announcement could not be posted");
            if matches!(&err, serenity::Error::Http(HttpError::UnsuccessfulRequest(r)) if r.status_code.is_client_error())
            {
                unreserve(&db.lock(), notice, id)?;
            }
        }
    }
    Ok(())
}

fn opening_copy(squads_enabled: bool) -> &'static str {
    if squads_enabled {
        "**Final Battle is live!** Sab saath mein! Damage scores 2×, up to 500 each. Top squad gets +300 squad points."
    } else {
        "**Final Battle is live!** Jaldi, get your hits in. Damage scores 2×, up to 500 each."
    }
}

struct Results {
    solo: Vec<(u64, i64)>,
    squads: Vec<(art::SquadBadge, i64)>,
    titles: Vec<(String, u64)>,
    badges: BTreeMap<u64, Option<art::SquadBadge>>,
}

impl Results {
    fn read(conn: &Connection, squads_enabled: bool) -> rusqlite::Result<Self> {
        let solo = score::top_members(conn, None, BOARD_SIZE)?;
        let squads = if squads_enabled {
            score::squad_totals(conn)?
                .into_iter()
                .filter(|(_, total)| *total > 0)
                .take(BOARD_SIZE)
                .map(|(squad, total)| (entry::badge(squad), total))
                .collect()
        } else {
            Vec::new()
        };
        let titles = titles(conn)?;
        let badges = solo
            .iter()
            .map(|&(id, _)| id)
            .chain(titles.iter().map(|&(_, id)| id))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|id| Ok((id, entry::member_badge(conn, id, squads_enabled)?)))
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self {
            solo,
            squads,
            titles,
            badges,
        })
    }

    fn copy(&self) -> String {
        let mut text = String::from("**Doomsday results**");
        if !self.solo.is_empty() {
            text.push_str("\n\n**Solo leaderboard**");
            for (i, (id, score)) in self.solo.iter().enumerate() {
                let _ = write!(text, "\n{}. <@{id}> · {score} pts", i + 1);
            }
        }
        if let Some((squad, score)) = self.squads.first() {
            let _ = write!(text, "\n\n🏆 **Top Squad** · {} · {score} pts", squad.name);
            for (place, (squad, score)) in self.squads.iter().enumerate().skip(1) {
                let _ = write!(text, "\n{}. {} · {score} pts", place + 1, squad.name);
            }
        }
        if !self.titles.is_empty() {
            text.push_str("\n\n**Solo titles**");
            for (title, id) in &self.titles {
                let _ = write!(text, "\n**{title}** · <@{id}>");
            }
        }
        if self.solo.is_empty() && self.squads.is_empty() && self.titles.is_empty() {
            text.push_str("\nNo scores or titles this time.");
        }
        text
    }

    async fn message(self, ctx: &Context) -> CreateMessage {
        let message = CreateMessage::new().content(self.copy());
        let Self {
            solo,
            squads,
            titles,
            badges,
        } = self;
        let people: BTreeMap<_, _> = futures::future::join_all(
            badges
                .into_iter()
                .map(|(id, badge)| async move { (id, entry::profile(ctx, id, badge).await) }),
        )
        .await
        .into_iter()
        .collect();
        let titles: Vec<_> = titles
            .into_iter()
            .filter_map(|(title, id)| Some((title, people.get(&id)?.clone())))
            .collect();
        let solo: Vec<_> = solo
            .into_iter()
            .filter_map(|(id, score)| Some((people.get(&id)?.clone(), score)))
            .collect();
        match tokio::task::spawn_blocking(move || art::finale(&solo, &squads, &titles)).await {
            Ok(Some(png)) => message.add_file(CreateAttachment::bytes(png, "doomsday-results.png")),
            Ok(None) => message,
            Err(err) => {
                tracing::warn!(%err, "doomsday finale: results card could not be drawn");
                message
            }
        }
    }
}

fn top(conn: &Connection, sql: &str, params: impl Params) -> rusqlite::Result<Option<u64>> {
    conn.query_row(sql, params, |row| Ok(row.get::<_, i64>(0)? as u64))
        .optional()
}

fn top_acts(conn: &Connection, kind: Kind) -> rusqlite::Result<Option<u64>> {
    top(
        conn,
        "SELECT user_id FROM dd_score WHERE user_id > 0 AND kind = ?1
         GROUP BY user_id ORDER BY COUNT(*) DESC, user_id LIMIT 1",
        [kind.key()],
    )
}

/// The solo titles as they stand: (title, member).
fn titles(conn: &Connection) -> rusqlite::Result<Vec<(String, u64)>> {
    let mvp = top(
        conn,
        "SELECT user_id FROM dd_score WHERE user_id > 0
         GROUP BY user_id ORDER BY SUM(amount) DESC, user_id LIMIT 1",
        [],
    )?;
    let doom_slayer = top(
        conn,
        "SELECT user_id FROM dd_score WHERE user_id > 0 AND kind IN (?1, ?2)
         GROUP BY user_id ORDER BY SUM(amount) DESC, user_id LIMIT 1",
        [Kind::Damage.key(), Kind::Final.key()],
    )?;
    Ok([
        ("MVP", mvp),
        ("Doom Slayer", doom_slayer),
        ("Snapper", snap(conn)?),
        ("Stone Thief", top_acts(conn, Kind::StoneSteal)?),
        ("Doom's Favourite", most_stones_lost(conn)?),
        ("Liberator", top_acts(conn, Kind::Liberation)?),
        ("Spoiler Criminal", spoiler_criminal(conn)?),
    ]
    .into_iter()
    .filter_map(|(title, user)| Some((title.to_owned(), user?)))
    .collect())
}

fn snap(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    top(
        conn,
        "SELECT user_id FROM dd_snaps WHERE user_id > 0
         GROUP BY user_id ORDER BY COUNT(*) DESC, MIN(ts), user_id LIMIT 1",
        [],
    )
}

fn most_stones_lost(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    top(
        conn,
        "SELECT holder FROM dd_stone_round
         WHERE holder > 0 AND closed_at IS NOT NULL AND winner = challenger AND winner <> holder
         GROUP BY holder ORDER BY COUNT(*) DESC, holder LIMIT 1",
        [],
    )
}

fn spoiler_criminal(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    top(
        conn,
        "SELECT user_id FROM dd_spoiler_hide WHERE user_id > 0
         GROUP BY user_id ORDER BY COUNT(*) DESC, user_id LIMIT 1",
        [],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::{doomsday::{memory, squad}, month::parse_ist};

    #[test]
    fn doomsday_finale_countdown_has_exact_ist_boundaries() {
        let open = parse_ist("2026-12-31 23:00").unwrap();
        let ten = parse_ist("2026-12-31 23:50").unwrap();
        let end = parse_ist("2027-01-01 00:00").unwrap();
        assert_eq!(due(open - 1, open, end), None);
        assert_eq!(due(open, open, end), Some(Notice::Opening));
        assert_eq!(due(ten - 1, open, end), Some(Notice::Opening));
        assert_eq!(due(ten, open, end), Some(Notice::TenMinutes));
        assert_eq!(due(end - 1, open, end), Some(Notice::TenMinutes));
        assert_eq!(due(end, open, end), Some(Notice::Results));
        assert_eq!(due(end + 3600, open, end), Some(Notice::Results));
    }

    #[test]
    fn doomsday_finale_delivery_marks_are_per_notice_and_room() {
        let conn = memory();
        assert_eq!(
            pending(&conn, Notice::Results, vec![1, 2]).unwrap(),
            vec![1, 2]
        );
        assert!(reserve(&conn, Notice::Results, 1).unwrap());
        assert!(!reserve(&conn, Notice::Results, 1).unwrap());
        assert_eq!(
            pending(&conn, Notice::Results, vec![1, 2]).unwrap(),
            vec![2]
        );
        assert_eq!(
            pending(&conn, Notice::Opening, vec![1, 2]).unwrap(),
            vec![1, 2]
        );
        unreserve(&conn, Notice::Results, 1).unwrap();
        assert!(reserve(&conn, Notice::Results, 1).unwrap());
    }

    #[test]
    fn doomsday_finale_titles_use_score_and_count_events() {
        let conn = memory();
        assert!(titles(&conn).unwrap().is_empty());
        let events = [
            (1, Kind::StoneHeld, 100),
            (2, Kind::Damage, 11),
            (2, Kind::Final, 15),
            (3, Kind::Damage, 25),
            (3, Kind::StoneSteal, 12),
            (4, Kind::StoneSteal, 2),
            (4, Kind::StoneSteal, 2),
            (4, Kind::Liberation, 12),
            (5, Kind::Liberation, 2),
            (5, Kind::Liberation, 2),
        ];
        for (i, (user, kind, amount)) in events.into_iter().enumerate() {
            score::add(&conn, user, None, kind, amount, 0, &i.to_string()).unwrap();
        }
        assert_eq!(
            titles(&conn).unwrap(),
            [
                ("MVP", 1),
                ("Doom Slayer", 2),
                ("Stone Thief", 4),
                ("Liberator", 5)
            ]
            .map(|(title, id)| (title.to_owned(), id)),
        );
    }

    #[test]
    fn doomsday_finale_ranks_solo_scores_and_awards_top_squad() {
        let mut conn = memory();
        let squad = squad::create(&mut conn, 2, "Metro Guardians", 1).unwrap();
        let invite = squad::invite(&mut conn, 2, 3, 5, 1).unwrap();
        squad::respond(&mut conn, 3, invite, true, 5, 1).unwrap();
        score::add(&conn, 1, None, Kind::StoneClaim, 25, 0, "claim").unwrap();
        score::add(&conn, 2, Some(squad.id), Kind::Damage, 16, 1, "hit-1").unwrap();
        score::add(&conn, 3, Some(squad.id), Kind::Damage, 15, 1, "hit-2").unwrap();
        score::add(&conn, 2, None, Kind::Damage, 2, 0, "solo-hit").unwrap();
        let results = Results::read(&conn, true).unwrap();
        assert_eq!(results.solo, [(1, 25), (2, 18), (3, 15)]);
        assert_eq!(results.squads[0].0.name, "Metro Guardians");
        assert_eq!(results.squads[0].1, 31);
        assert_eq!(results.titles[0], ("MVP".to_owned(), 1));
        assert!(
            results
                .copy()
                .contains("**Top Squad** · Metro Guardians · 31 pts")
        );

        let solo_results = Results::read(&conn, false).unwrap();
        assert_eq!(solo_results.solo, results.solo);
        assert_eq!(solo_results.titles, results.titles);
        assert!(solo_results.squads.is_empty());
        assert!(solo_results.badges.values().all(Option::is_none));
        assert!(!solo_results.copy().contains("Squad"));
        assert!(!opening_copy(false).contains("squad"));
    }

    #[test]
    fn doomsday_finale_stone_titles_use_completed_snaps_and_successful_steals() {
        let conn = memory();
        conn.execute_batch(
            "INSERT INTO dd_stone_holding (stone, holder) VALUES
                ('space', 11), ('mind', 11), ('reality', 12), ('power', 12), ('time', 3);
             INSERT INTO dd_stone_round
                (channel_id, stone, riddle, started_at, closed_at, first_correct_at_ms, challenger, holder, winner)
             VALUES
                (1, 'space', '', 0, 5, NULL, NULL, NULL, 11),
                (1, 'space', '', 0, 15, 14000, 3, 11, 3),
                (1, 'space', '', 0, 22, 19000, 11, 3, 11),
                (1, 'mind', '', 0, 25, NULL, NULL, NULL, 11),
                (1, 'reality', '', 0, 23, 18000, 12, 3, 12),
                (1, 'power', '', 0, 25, NULL, NULL, NULL, 12),
                (1, 'reality', '', 0, 30, 29000, 4, 12, 12),
                (1, 'reality', '', 0, 35, NULL, 4, 12, 12),
                (1, 'reality', '', 0, NULL, 38000, 4, 12, NULL),
                (1, 'time', '', 0, 1, NULL, NULL, NULL, 3);",
        )
        .unwrap();
        assert_eq!(titles(&conn).unwrap(), [("Doom's Favourite".to_owned(), 3)]);
        conn.execute_batch(
            "INSERT INTO dd_snaps (user_id, ts) VALUES (13, 8), (13, 9), (14, 9), (14, 10);",
        )
        .unwrap();
        assert_eq!(
            titles(&conn).unwrap(),
            [("Snapper", 13), ("Doom's Favourite", 3)].map(|(title, id)| (title.to_owned(), id))
        );
    }

    #[test]
    fn doomsday_finale_spoiler_title_counts_hides_and_ignores_notices() {
        let conn = memory();
        conn.execute_batch(
            "INSERT INTO dd_spoiler_notice (user_id, ist_day) VALUES (1, 1), (1, 2);",
        )
        .unwrap();
        assert!(titles(&conn).unwrap().is_empty());
        conn.execute_batch(
            "INSERT INTO dd_spoiler_hide (message_id, user_id) VALUES (1, 2), (2, 2), (3, 1);",
        )
        .unwrap();
        assert_eq!(
            titles(&conn).unwrap(),
            vec![("Spoiler Criminal".to_owned(), 2)]
        );
    }
}
