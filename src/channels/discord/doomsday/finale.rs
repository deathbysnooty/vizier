//! 31 Dec: the countdown, the results and the titles at midnight IST.

use std::{collections::BTreeMap, time::Duration};

use rusqlite::{Connection, OptionalExtension, Params, params};
use serenity::all::{
    ChannelId, Context, CreateAllowedMentions, CreateAttachment, CreateMessage, Nonce, UserId,
};

use super::score::Kind;
use super::{Team, art, score, team};
use crate::channels::discord::{house, roast};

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

fn mark_sent(conn: &Connection, notice: Notice, channel: u64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO dd_finale_post (notice, channel_id) VALUES (?1, ?2)",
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
    let targets = super::channel().map_or_else(|| house::common_room_ids(ctx), |id| vec![id]);
    let channels = pending(&db.lock(), notice, targets)?;
    if channels.is_empty() {
        return Ok(());
    }
    let message = match notice {
        Notice::Opening => {
            CreateMessage::new().content("**Final Battle is live!** Hit Doom. Sab saath mein!")
        }
        Notice::TenMinutes => {
            CreateMessage::new().content("**Final 10 minutes!** Jaldi, get your last hits in.")
        }
        Notice::Results => {
            let results = Results::read(&db.lock())?;
            results.message(ctx).await
        }
    }
    .allowed_mentions(CreateAllowedMentions::new());

    for id in channels {
        let message = message
            .clone()
            .nonce(Nonce::String(format!("dd{}{id:x}", notice.key())))
            .enforce_nonce(true);
        match ChannelId::new(id).send_message(&ctx.http, message).await {
            Ok(_) => mark_sent(&db.lock(), notice, id)?,
            Err(err) => {
                tracing::warn!(channel = id, ?notice, %err, "doomsday finale: announcement could not be posted")
            }
        }
    }
    Ok(())
}

struct Results {
    winner: Team,
    totals: Vec<(Team, i64)>,
    titles: Vec<(String, u64, Option<Team>)>,
}

impl Results {
    fn read(conn: &Connection) -> anyhow::Result<Self> {
        let totals = score::team_totals(conn)?;
        let &(winner, _) = totals
            .first()
            .ok_or_else(|| anyhow::anyhow!("no Doomsday teams"))?;
        let titles = titles(conn)?
            .into_iter()
            .map(|(title, id)| Ok((title, id, team::of(conn, id)?)))
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self {
            winner,
            totals,
            titles,
        })
    }

    fn copy(&self) -> String {
        let totals = self
            .totals
            .iter()
            .map(|(team, score)| format!("{} {score}", team.name()))
            .collect::<Vec<_>>()
            .join(" · ");
        let mut text = format!(
            "**Doomsday results**\n🏆 **Top Team** · {}\n{totals}",
            self.winner.name()
        );
        for (title, id, _) in &self.titles {
            text.push_str(&format!("\n**{title}** · <@{id}>"));
        }
        text
    }

    async fn message(self, ctx: &Context) -> CreateMessage {
        let message = CreateMessage::new().content(self.copy());
        let Self {
            winner,
            totals,
            titles,
        } = self;
        let holders: BTreeMap<_, _> = titles.iter().map(|(_, id, team)| (*id, *team)).collect();
        let people: BTreeMap<_, _> = futures::future::join_all(
            holders
                .into_iter()
                .map(|(id, team)| async move { (id, title_holder(ctx, id, team).await) }),
        )
        .await
        .into_iter()
        .collect();
        let titles: Vec<_> = titles
            .into_iter()
            .filter_map(|(title, id, _)| Some((title, people.get(&id)?.clone())))
            .collect();
        match tokio::task::spawn_blocking(move || art::finale(winner, &totals, &titles)).await {
            Ok(Some(png)) => message.add_file(CreateAttachment::bytes(png, "doomsday-results.png")),
            Ok(None) => message,
            Err(err) => {
                tracing::warn!(%err, "doomsday finale: results card could not be drawn");
                message
            }
        }
    }
}

async fn title_holder(ctx: &Context, id: u64, team: Option<Team>) -> art::Person {
    let user = UserId::new(id);
    let mut profile = ctx.cache.guilds().into_iter().find_map(|guild| {
        let guild = ctx.cache.guild(guild)?;
        let member = guild.members.get(&user)?;
        Some((member.display_name().to_owned(), member.face()))
    });
    if profile.is_none() {
        profile = tokio::time::timeout(Duration::from_secs(3), user.to_user(ctx))
            .await
            .ok()
            .and_then(Result::ok)
            .map(|user| (user.display_name().to_owned(), user.face()));
    }
    match profile {
        Some((name, url)) => art::Person {
            name,
            avatar: roast::avatar_of(vec![url.replace("size=1024", "size=256")]).await,
            team,
        },
        None => art::Person {
            name: "Member".to_owned(),
            avatar: None,
            team,
        },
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

/// The titles as they stand: (title, member). Used by the results and the page.
pub fn titles(conn: &Connection) -> rusqlite::Result<Vec<(String, u64)>> {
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
        ("The Snap", snap(conn)?),
        ("Stone Thief", top_acts(conn, Kind::StoneSteal)?),
        ("Doom's Favourite", most_stones_lost(conn)?),
        ("Liberator", top_acts(conn, Kind::Liberation)?),
        ("Spoiler Criminal", spoiler_criminal(conn)?),
    ]
    .into_iter()
    .filter_map(|(title, user)| Some((title.to_owned(), user?)))
    .collect())
}

fn has_table(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )
}

fn snap(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    if !has_table(conn, "dd_stone_holding")? {
        return Ok(None);
    }
    if !has_table(conn, "dd_stone_round")? {
        return top(
            conn,
            "SELECT holder FROM dd_stone_holding WHERE holder > 0
             GROUP BY holder ORDER BY COUNT(*) DESC, holder LIMIT 1",
            [],
        );
    }
    // A successful claim or steal starts the current uninterrupted hold.
    // Stones records answers in milliseconds and round closure in seconds.
    top(
        conn,
        "WITH tenures AS (
            SELECT h.holder, (
                SELECT MAX(COALESCE(r.first_correct_at, r.closed_at * 1000))
                FROM dd_stone_round r
                WHERE r.stone = h.stone AND r.winner = h.holder AND r.closed_at IS NOT NULL
                AND (r.challenger IS NULL OR (r.winner = r.challenger AND r.winner <> r.holder))
            ) AS held_since
            FROM dd_stone_holding h WHERE h.holder > 0
         )
         SELECT holder FROM tenures GROUP BY holder
         ORDER BY COUNT(*) DESC, MIN(held_since) NULLS LAST, holder LIMIT 1",
        [],
    )
}

fn most_stones_lost(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    if !has_table(conn, "dd_stone_round")? {
        return Ok(None);
    }
    top(
        conn,
        "SELECT holder FROM dd_stone_round
         WHERE holder > 0 AND closed_at IS NOT NULL AND winner = challenger AND winner <> holder
         GROUP BY holder ORDER BY COUNT(*) DESC, holder LIMIT 1",
        [],
    )
}

fn spoiler_criminal(conn: &Connection) -> rusqlite::Result<Option<u64>> {
    if !has_table(conn, "dd_spoiler_hide")? {
        return Ok(None);
    }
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
    use crate::channels::discord::{doomsday::memory, month::parse_ist};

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
        mark_sent(&conn, Notice::Results, 1).unwrap();
        mark_sent(&conn, Notice::Results, 1).unwrap();
        assert_eq!(
            pending(&conn, Notice::Results, vec![1, 2]).unwrap(),
            vec![2]
        );
        assert_eq!(
            pending(&conn, Notice::Opening, vec![1, 2]).unwrap(),
            vec![1, 2]
        );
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
            score::add(&conn, user, Team::Avengers, kind, amount, 0, &i.to_string()).unwrap();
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
    fn doomsday_finale_rankings_use_team_totals() {
        let conn = memory();
        score::add(&conn, 1, Team::XMen, Kind::StoneClaim, 25, 0, "claim").unwrap();
        score::add(&conn, 2, Team::Thunderbolts, Kind::Damage, 15, 0, "hit-1").unwrap();
        score::add(&conn, 3, Team::Thunderbolts, Kind::Damage, 15, 0, "hit-2").unwrap();
        let results = Results::read(&conn).unwrap();
        assert_eq!(results.winner, Team::Thunderbolts);
        assert_eq!(results.totals[0], (Team::Thunderbolts, 30));
        assert_eq!(results.titles[0].0, "MVP");
        assert!(results.copy().contains("**Top Team** · Thunderbolts"));
    }

    #[test]
    fn doomsday_finale_stone_titles_use_current_holds_and_successful_steals() {
        let conn = memory();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS dd_stone_holding (stone TEXT PRIMARY KEY, holder INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS dd_stone_round (
                channel_id INTEGER NOT NULL, stone TEXT, riddle TEXT NOT NULL, started_at INTEGER NOT NULL,
                closed_at INTEGER, first_correct_at INTEGER, challenger INTEGER, holder INTEGER, winner INTEGER);
             INSERT INTO dd_stone_holding (stone, holder) VALUES
                ('space', 11), ('mind', 11), ('reality', 12), ('power', 12), ('time', 3);
             INSERT INTO dd_stone_round
                (channel_id, stone, riddle, started_at, closed_at, first_correct_at, challenger, holder, winner)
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
        // The answer time breaks the count tie. A defense preserves the hold,
        // and regaining a lost Stone starts a new hold.
        assert_eq!(
            titles(&conn).unwrap(),
            [("The Snap", 12), ("Doom's Favourite", 3)].map(|(title, id)| (title.to_owned(), id))
        );
    }

    #[test]
    fn doomsday_finale_spoiler_title_counts_hides_when_available() {
        let conn = memory();
        conn.execute_batch(
            "DROP TABLE IF EXISTS dd_spoiler_hide;
             CREATE TABLE IF NOT EXISTS dd_spoiler_notice (user_id INTEGER NOT NULL, ist_day INTEGER NOT NULL);
             INSERT INTO dd_spoiler_notice (user_id, ist_day) VALUES (1, 1), (1, 2);",
        )
        .unwrap();
        assert!(titles(&conn).unwrap().is_empty());
        conn.execute_batch(
            "CREATE TABLE dd_spoiler_hide (message_id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL);
             INSERT INTO dd_spoiler_hide (message_id, user_id) VALUES (1, 2), (2, 2), (3, 1);",
        )
        .unwrap();
        assert_eq!(
            titles(&conn).unwrap(),
            vec![("Spoiler Criminal".to_owned(), 2)]
        );
    }
}
