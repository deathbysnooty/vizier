//! The member hub and scheduled event posts.

mod squads;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use rusqlite::{Connection, params};
use serenity::all::{
    ButtonStyle, ChannelId, CommandInteraction, ComponentInteraction, Context, CreateActionRow,
    CreateAllowedMentions, CreateAttachment, CreateButton, CreateCommand, CreateMessage,
    EditInteractionResponse, InteractionContext, Member, ModalInteraction, Nonce, User, UserId,
};
use serenity::http::HttpError;

use super::super::{house, image_fetch, stats};
use super::{Phase, art, finale, raid, score, squad, stones};

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_entry_post (
        notice TEXT NOT NULL, channel_id INTEGER NOT NULL, PRIMARY KEY (notice,channel_id));
";

pub fn command() -> CreateCommand {
    CreateCommand::new("doomsday")
        .description("your Doomsday card, standings, rules and squad")
        .contexts(vec![InteractionContext::Guild])
}

pub fn event_button() -> CreateButton {
    button("dd:open", "🛡️ Doomsday").style(ButtonStyle::Primary)
}

fn button(id: impl Into<String>, text: &str) -> CreateButton {
    CreateButton::new(id)
        .label(text)
        .style(ButtonStyle::Secondary)
}

fn navigation(now: i64) -> CreateActionRow {
    let mut tabs = vec![
        button("dd:card", "My card"),
        button("dd:standings", "Standings"),
        button("dd:guide", "How to play"),
    ];
    if super::squads_open(now) {
        tabs.push(button("dd:squad", "Squads"));
    }
    CreateActionRow::Buttons(tabs)
}

fn guide() -> String {
    format!(
        "🛡️ **Doomsday | How to play**\n         💎 Answer drop riddles in chat. Claim Stones, hold them for daily points, or win one in a Clash.\n         ⚔️ Tap **Hit** or **Power move** on Doom's raid card. If Doom wins, he takes a channel until you win it back.\n         🫂 Start solo. From <t:{}:f>, use **Squads** to team up. Hit together for a combo.\n         🔥 Final Battle <t:{}:f> · Results <t:{}:t>.\n         Your Doomsday score lives here. House Cup points are separate.",
        super::squads_at(),
        super::final_at(),
        super::ends_at(),
    )
}

pub async fn on_command(ctx: &Context, command: &CommandInteraction) {
    if command.defer_ephemeral(&ctx.http).await.is_ok() {
        let response = if command
            .guild_id
            .is_some_and(|id| super::event_guild(ctx) == Some(id))
        {
            page(ctx, &command.user, command.member.as_deref(), "dd:open").await
        } else {
            EditInteractionResponse::new().content("Open Doomsday in the event server.")
        };
        let _ = command.edit_response(&ctx.http, response).await;
    }
}

pub async fn on_component(ctx: &Context, c: &ComponentInteraction) {
    if c.data.custom_id.starts_with("dd:squad") {
        squads::on_component(ctx, c).await;
        return;
    }
    if c.defer_ephemeral(&ctx.http).await.is_ok() {
        let response = if c
            .guild_id
            .is_some_and(|id| super::event_guild(ctx) == Some(id))
        {
            page(ctx, &c.user, c.member.as_ref(), &c.data.custom_id).await
        } else {
            EditInteractionResponse::new().content("Open Doomsday in the event server.")
        };
        let _ = c.edit_response(&ctx.http, response).await;
    }
}

pub async fn on_modal(ctx: &Context, modal: &ModalInteraction) {
    squads::on_modal(ctx, modal).await;
}

async fn page(
    ctx: &Context,
    user: &User,
    member: Option<&Member>,
    tab: &str,
) -> EditInteractionResponse {
    let now = Utc::now().timestamp();
    let response = EditInteractionResponse::new()
        .allowed_mentions(CreateAllowedMentions::new())
        .components(vec![navigation(now)]);
    match super::phase(now) {
        Phase::Off => return response.content("Doomsday is switched off."),
        Phase::Before if tab != "dd:guide" => {
            return response.content(format!(
                "Doomsday opens <t:{}:f>. Abhi se ready!",
                super::starts_at()
            ));
        }
        _ => {}
    }
    let result = match tab {
        "dd:open" | "dd:card" => member_card(user, member).await,
        "dd:standings" => standings(ctx).await,
        _ => Ok((guide(), None)),
    };
    match result {
        Ok((copy, Some(image))) => response.content(copy).new_attachment(image),
        Ok((copy, None)) => response.content(copy),
        Err(err) => {
            tracing::warn!(%err, "doomsday: could not open event card");
            response.content("Couldn't load Doomsday. Try again in a bit?")
        }
    }
}

pub(super) fn badge(s: squad::Squad) -> art::SquadBadge {
    art::SquadBadge {
        name: s.name,
        colour: s.colour,
    }
}

async fn avatar(url: String) -> Option<Vec<u8>> {
    image_fetch::get(
        &url.replace("size=1024", "size=256"),
        2 * 1024 * 1024,
        Duration::from_secs(4),
    )
    .await
    .ok()
}

async fn member_card(
    user: &User,
    member: Option<&Member>,
) -> anyhow::Result<(String, Option<CreateAttachment>)> {
    let store = super::db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
    let id = user.id.get();
    let (points, rank, squad, held) = {
        let conn = store.lock();
        let held = stones::holders(&conn)?
            .into_iter()
            .filter_map(|(stone, holder)| (holder == Some(id)).then_some(stone))
            .collect::<Vec<_>>();
        (
            score::member_total(&conn, id)?,
            score::member_rank(&conn, id)?,
            squad::of(&conn, id)?.map(badge),
            held,
        )
    };
    let side = squad.as_ref().map_or("Solo", |b| b.name.as_str());
    let rank_line = rank.map_or_else(|| "Unranked".to_owned(), |i| format!("#{i} solo"));
    let mut copy = format!("**Your Doomsday card** · {rank_line} · {points} pts · {side}");
    if !held.is_empty() {
        let names = held
            .iter()
            .map(|stone| stone.name())
            .collect::<Vec<_>>()
            .join(", ");
        copy.push_str(&format!("\n💎 {names}"));
    }
    let name = member
        .map_or_else(|| user.display_name(), Member::display_name)
        .to_owned();
    let avatar = avatar(member.map_or_else(|| user.face(), Member::face)).await;
    let person = art::Person {
        name,
        avatar,
        squad,
    };
    let image = tokio::task::spawn_blocking(move || {
        art::member_card(&person, points, rank.unwrap_or(0), &held)
    })
    .await?;
    Ok((
        copy,
        image.map(|png| CreateAttachment::bytes(png, "doomsday-card.png")),
    ))
}

struct Standings {
    solo: Vec<(u64, i64)>,
    squads: Vec<(art::SquadBadge, i64)>,
    holders: Vec<(super::Stone, Option<u64>)>,
    badges: BTreeMap<u64, Option<art::SquadBadge>>,
}

impl Standings {
    fn read(conn: &Connection) -> rusqlite::Result<Self> {
        let solo = score::top_members(conn, None, 4)?;
        let squads = score::squad_totals(conn)?
            .into_iter()
            .take(4)
            .map(|(s, pts)| (badge(s), pts))
            .collect();
        let holders = stones::holders(conn)?;
        let ids: BTreeSet<_> = solo
            .iter()
            .map(|&(id, _)| id)
            .chain(holders.iter().filter_map(|&(_, id)| id))
            .collect();
        let badges = ids
            .into_iter()
            .map(|id| Ok((id, squad::of(conn, id)?.map(badge))))
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self {
            solo,
            squads,
            holders,
            badges,
        })
    }
}

pub(super) async fn profile(ctx: &Context, id: u64, squad: Option<art::SquadBadge>) -> art::Person {
    let user_id = UserId::new(id);
    let member = ctx.cache.guilds().into_iter().find_map(|guild| {
        ctx.cache
            .guild(guild)?
            .members
            .get(&user_id)
            .map(|member| (member.display_name().to_owned(), member.face()))
    });
    let (name, url) = if let Some(member) = member {
        (member.0, Some(member.1))
    } else if let Ok(Ok(user)) =
        tokio::time::timeout(Duration::from_secs(3), user_id.to_user(ctx)).await
    {
        (user.display_name().to_owned(), Some(user.face()))
    } else {
        ("Unknown player".to_owned(), None)
    };
    let avatar = match url {
        Some(url) => avatar(url).await,
        None => None,
    };
    art::Person {
        name,
        avatar,
        squad,
    }
}

async fn standings(ctx: &Context) -> anyhow::Result<(String, Option<CreateAttachment>)> {
    let store = super::db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
    let Standings {
        solo,
        squads,
        holders,
        badges,
    } = Standings::read(&store.lock())?;
    let people: BTreeMap<_, _> = futures::future::join_all(
        badges
            .into_iter()
            .map(|(id, badge)| async move { (id, profile(ctx, id, badge).await) }),
    )
    .await
    .into_iter()
    .collect();
    let solo: Vec<_> = solo
        .into_iter()
        .filter_map(|(id, score)| Some((people.get(&id)?.clone(), score)))
        .collect();
    let holders: Vec<_> = holders
        .into_iter()
        .map(|(stone, id)| (stone, id.and_then(|id| people.get(&id)).cloned()))
        .collect();
    let mut copy = String::from("**Doomsday standings**");
    if let Some((person, points)) = solo.first() {
        copy.push_str(&format!("\n🥇 Solo lead · {} · {points} pts", person.name));
    } else {
        copy.push_str("\nThe solo board is waiting for its first points.");
    }
    if let Some((badge, points)) = squads.first() {
        copy.push_str(&format!("\n🫂 Squad lead · {} · {points} pts", badge.name));
    }
    let image =
        tokio::task::spawn_blocking(move || art::standings(&solo, &squads, &holders)).await?;
    Ok((
        copy,
        image.map(|png| CreateAttachment::bytes(png, "doomsday-standings.png")),
    ))
}

pub fn channels(ctx: &Context) -> Vec<u64> {
    if let Some(id) = super::channel() {
        return vec![id];
    }
    let mut rooms = house::common_room_ids(ctx);
    if let Some(id) = super::super::control::id("VIZIER_HOUSE_CHANNEL").filter(|id| *id != 0)
        && !rooms.contains(&id)
    {
        rooms.push(id);
    }
    let guild = super::event_guild(ctx).and_then(|id| ctx.cache.guild(id));
    rooms.retain(|id| {
        guild
            .as_ref()
            .is_some_and(|guild| guild.channels.contains_key(&ChannelId::new(*id)))
    });
    rooms
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Launch,
    SquadsOpen,
    Release,
    Daily(i64),
}

impl Notice {
    fn key(self) -> String {
        match self {
            Self::Launch => "L".into(),
            Self::SquadsOpen => "Q".into(),
            Self::Release => "R".into(),
            Self::Daily(ist_day) => format!("D{ist_day:x}"),
        }
    }

    async fn post(self, ctx: &Context) -> anyhow::Result<CreateMessage> {
        let (text, attachment) = match self {
            Self::Launch => {
                let png = tokio::task::spawn_blocking(|| {
                    art::banner("DOOMSDAY", "THE HUNT BEGINS", [104, 216, 157])
                })
                .await?;
                (
                    guide(),
                    png.map(|png| CreateAttachment::bytes(png, "doomsday-launch.png")),
                )
            }
            Self::SquadsOpen => {
                let size = super::squad_size();
                let png = tokio::task::spawn_blocking(move || art::squads_open(size)).await?;
                (
                    format!(
                        "🫂 **Squads are open!** Tap **Doomsday → Squads** to make one and invite friends. Up to {size} per squad. Your solo score keeps counting."
                    ),
                    png.map(|png| CreateAttachment::bytes(png, "doomsday-squads.png")),
                )
            }
            Self::Release => {
                let subtitle = if super::spoiler_days() > 0 {
                    "SPOILER SHIELD UP"
                } else {
                    "KEEP PLOT TALK TAGGED"
                };
                let png = tokio::task::spawn_blocking(move || {
                    art::banner("RELEASE DAY", subtitle, [228, 170, 86])
                })
                .await?;
                (
                    "🎬 **It's release day!** Keep plot talk in spoiler rooms or behind spoiler tags. Baaki log bhi dekhenge!".to_owned(),
                    png.map(|png| CreateAttachment::bytes(png, "doomsday-release.png")),
                )
            }
            Self::Daily(_) => standings(ctx).await?,
        };
        let message = CreateMessage::new()
            .content(text)
            .allowed_mentions(CreateAllowedMentions::new())
            .components(vec![CreateActionRow::Buttons(vec![event_button()])]);
        Ok(match attachment {
            Some(file) => message.add_file(file),
            None => message,
        })
    }
}

fn due_notices(now: i64, start: i64, squads_at: i64, release: i64, end: i64) -> Vec<Notice> {
    if !(start..end).contains(&now) {
        return vec![];
    }
    let offset = i64::from(stats::ist().local_minus_utc());
    let local = now + offset;
    let day = local.div_euclid(86_400);
    let mut due = vec![Notice::Launch];
    if now >= release && (release + offset).div_euclid(86_400) == day {
        due.push(Notice::Release);
    }
    if now >= squads_at {
        due.push(Notice::SquadsOpen);
    }
    if local.rem_euclid(86_400) >= 21 * 3600 {
        due.push(Notice::Daily(day));
    }
    due
}

fn reserved(conn: &Connection, key: &str, channel: u64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM dd_entry_post WHERE notice=?1 AND channel_id=?2)",
        params![key, channel as i64],
        |row| row.get(0),
    )
}

fn reserve(conn: &Connection, key: &str, channel: u64) -> rusqlite::Result<bool> {
    conn.execute(
        "INSERT OR IGNORE INTO dd_entry_post (notice,channel_id) VALUES (?1,?2)",
        params![key, channel as i64],
    )
    .map(|rows| rows == 1)
}

async fn announce(ctx: &Context, now: i64) -> anyhow::Result<()> {
    let Some(store) = super::db() else {
        return Ok(());
    };
    let channels = channels(ctx);
    for notice in due_notices(
        now,
        super::starts_at(),
        super::squads_at(),
        super::release_at(),
        super::ends_at(),
    ) {
        let key = notice.key();
        let mut pending = Vec::new();
        for &channel in &channels {
            if !reserved(&store.lock(), &key, channel)? {
                pending.push(channel);
            }
        }
        if pending.is_empty() {
            continue;
        }
        let message = notice.post(ctx).await?;
        for channel in pending {
            // Reserve before the HTTP request so a crash or timeout never duplicates the post.
            if !reserve(&store.lock(), &key, channel)? {
                continue;
            }
            let post = message
                .clone()
                .nonce(Nonce::String(format!("dd{key}{channel:x}")))
                .enforce_nonce(true);
            if let Err(err) = ChannelId::new(channel).send_message(&ctx.http, post).await {
                tracing::warn!(%err, channel, ?notice, "doomsday: announcement delivery failed");
                if matches!(&err, serenity::Error::Http(HttpError::UnsuccessfulRequest(r)) if r.status_code.is_client_error())
                {
                    store.lock().execute(
                        "DELETE FROM dd_entry_post WHERE notice=?1 AND channel_id=?2",
                        params![&key, channel as i64],
                    )?;
                }
            }
        }
    }
    Ok(())
}

pub fn spawn(ctx: Context) {
    static RUNNING: OnceLock<()> = OnceLock::new();
    if RUNNING.set(()).is_err() || super::db().is_none() {
        return;
    }
    tokio::spawn(async move {
        let mut released = false;
        let mut clock = tokio::time::interval(Duration::from_secs(30));
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            clock.tick().await;
            let now = Utc::now().timestamp();
            let phase = super::phase(now);
            match phase {
                Phase::Running | Phase::Final => {
                    released = false;
                    if let Err(err) = announce(&ctx, now).await {
                        tracing::warn!(%err, "doomsday: couldn't prepare announcements");
                    }
                    tokio::join!(
                        stones::tick(&ctx, now),
                        raid::tick(&ctx, now),
                        finale::tick(&ctx, now),
                    );
                }
                Phase::Off | Phase::Over => {
                    if !released {
                        raid::release_all(&ctx).await;
                        released = true;
                    }
                    if phase == Phase::Over {
                        finale::tick(&ctx, now).await;
                    }
                }
                Phase::Before => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_follow_the_ist_day_and_event_window() {
        let time = |input| crate::channels::discord::month::parse_ist(input).unwrap();
        let start = time("2026-12-12 20:00");
        let squads = time("2026-12-19 20:00");
        let release = time("2026-12-18 00:00");
        let end = time("2027-01-01 00:00");
        let due = |now| due_notices(now, start, squads, release, end);
        assert!(due(start - 1).is_empty());
        assert_eq!(due(start), vec![Notice::Launch]);
        assert_eq!(due(release), vec![Notice::Launch, Notice::Release]);
        assert_eq!(due(release + 86_400), vec![Notice::Launch]);
        assert_eq!(due(squads), vec![Notice::Launch, Notice::SquadsOpen]);
        let daily = time("2026-12-19 21:00");
        assert_eq!(due(daily - 1).len(), 2);
        assert!(matches!(due(daily).last(), Some(Notice::Daily(_))));
        assert!(due(end).is_empty());
    }

    #[test]
    fn announcement_reservations_are_per_notice_and_room() {
        let conn = super::super::memory();
        assert!(reserve(&conn, "L", 1).unwrap());
        assert!(!reserve(&conn, "L", 1).unwrap());
        assert!(reserved(&conn, "L", 1).unwrap());
        assert!(reserve(&conn, "L", 2).unwrap());
        assert!(reserve(&conn, "Q", 1).unwrap());
    }
}
