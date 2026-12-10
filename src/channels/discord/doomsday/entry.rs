//! The member hub and scheduled event posts.

mod squads;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use rusqlite::{Connection, params};
use serenity::all::{
    ButtonStyle, ChannelId, CommandInteraction, ComponentInteraction, Context, CreateActionRow,
    CreateAllowedMentions, CreateAttachment, CreateButton, CreateCommand, CreateEmbed,
    CreateMessage, EditInteractionResponse, InteractionContext, Member, MessageFlags,
    ModalInteraction, Nonce, User, UserId,
};
use serenity::http::HttpError;

use super::super::{house, image_fetch, stats};
use super::{Joker, Phase, art, cards, finale, raid, score, squad, stones};

const LIVE_STATS: &str = "https://37-27-180-72.sslip.io/stats?view=doomsday";
const CHAI_BUTTON: &str = "dd:card:chai";

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dd_entry_post (
        notice TEXT NOT NULL, channel_id INTEGER NOT NULL, PRIMARY KEY (notice,channel_id));
";

pub fn command() -> CreateCommand {
    CreateCommand::new("doomsday")
        .description("Your Doomsday card, standings and rules")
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

fn rule_caption(page: usize, squads_enabled: bool) -> String {
    match page {
        1 if squads_enabled => format!(
            "**Doomsday** · <t:{}:f> to <t:{}:f>\nStart solo. Squads open <t:{}:f>.",
            super::starts_at(), super::ends_at(), super::squads_at(),
        ),
        1 => format!(
            "**Doomsday** · <t:{}:f> to <t:{}:f>\nEvery player for themselves.",
            super::starts_at(), super::ends_at(),
        ),
        2 => "**Stones** · Solve chat riddles to claim one (+50), Clash to steal (+75), or hold for +15 per Stone per IST day.\nAll six? SNAP for +300 and the Snapper badge. Doom's channels are freed and the Stones scatter.".into(),
        3 => "**Doom Raids** · Hit or tap Power Move. Join voice for more damage.\nUp to 150 damage points per raid, plus 60 on a win or 20 on a loss if you hit. A win frees a channel. A loss puts one in Doom's hands.".into(),
        4 => "**Mystery Cards** · Drops are face-down. First Grab wins. One grab per 30 min, up to three held.\nEarn up to +10 for a good card. Huang is a trap worth −25.".into(),
        5 if squads_enabled => format!(
            "**Squads & Final Battle** · Squads open <t:{}:f>. Hit together for a combo.\nFinal Battle <t:{}:f> · Titles and results <t:{}:t>.",
            super::squads_at(), super::final_at(), super::ends_at(),
        ),
        5 => format!(
            "**Final Battle & Titles** · <t:{}:f>\nDamage scores 2×, up to 500 each. Results and titles at <t:{}:t>.",
            super::final_at(), super::ends_at(),
        ),
        _ => format!(
            "**Points & Spoiler Shield** · Earn up to 600 per IST day. Final Battle and Snap have their own points.\nFrom <t:{}:f>, keep plot talk in spoiler rooms or behind spoiler tags. [Live scores]({LIVE_STATS})",
            super::release_at(),
        ),
    }
}

fn guide_page(tab: &str) -> Option<usize> {
    if tab == "dd:guide" {
        return Some(1);
    }
    let page = tab.strip_prefix("dd:guide:")?.parse().ok()?;
    (1..=art::RULE_PAGES).contains(&page).then_some(page)
}

fn rule_attachment(page: usize) -> Option<CreateAttachment> {
    art::rules(page).map(|png| CreateAttachment::bytes(png, format!("doomsday-rules-{page}.png")))
}

async fn rules_page(now: i64, page: usize) -> EditInteractionResponse {
    let mut pages = vec![
        button(format!("dd:guide:{}", page.saturating_sub(1)), "◀").disabled(page == 1),
        button(format!("dd:guide:{}", page + 1), "▶").disabled(page == art::RULE_PAGES),
    ];
    if page == art::RULE_PAGES {
        pages.push(CreateButton::new_link(LIVE_STATS).label("Live scores"));
    }
    let response = EditInteractionResponse::new()
        .allowed_mentions(CreateAllowedMentions::new())
        .components(vec![navigation(now), CreateActionRow::Buttons(pages)])
        .content(format!(
            "**How to play · {page}/{}**\n{}",
            art::RULE_PAGES,
            rule_caption(page, super::squads_enabled())
        ))
        .clear_attachments();
    match tokio::task::spawn_blocking(move || rule_attachment(page)).await {
        Ok(Some(image)) => response.new_attachment(image),
        _ => response,
    }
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
    let private = c
        .message
        .flags
        .is_some_and(|flags| flags.contains(MessageFlags::EPHEMERAL));
    let deferred = if private {
        c.defer(&ctx.http).await
    } else {
        c.defer_ephemeral(&ctx.http).await
    };
    if deferred.is_ok() {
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
        .components(vec![navigation(now)])
        .clear_attachments();
    let phase = super::phase(now);
    let guide = guide_page(tab);
    match phase {
        Phase::Off => return response.content("Doomsday is switched off."),
        Phase::Before if guide.is_none() => {
            return response.content(format!(
                "Doomsday opens <t:{}:f>. Abhi se ready!",
                super::starts_at()
            ));
        }
        _ => {}
    }
    if let Some(guide) = guide {
        return rules_page(now, guide).await;
    }
    let result = if tab == "dd:standings" {
        standings(ctx)
            .await
            .map(|(copy, image)| (copy, image, false))
    } else {
        member_card(user, member, now, phase, tab == CHAI_BUTTON).await
    };
    match result {
        Ok((copy, image, chai_ready)) => {
            let response = response.content(copy);
            let response = if chai_ready {
                response.components(vec![
                    navigation(now),
                    CreateActionRow::Buttons(vec![button(CHAI_BUTTON, "☕ Use Chai Break")]),
                ])
            } else {
                response
            };
            match image {
                Some(image) => response.new_attachment(image),
                None => response,
            }
        }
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

pub(super) fn member_badge(
    conn: &Connection,
    user: u64,
    squads_enabled: bool,
) -> rusqlite::Result<Option<art::SquadBadge>> {
    if squads_enabled {
        Ok(squad::of(conn, user)?.map(badge))
    } else {
        Ok(None)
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
    now: i64,
    phase: Phase,
    use_chai: bool,
) -> anyhow::Result<(String, Option<CreateAttachment>, bool)> {
    let store = super::db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
    let id = user.id.get();
    let clashes_open = phase == Phase::Running;
    let (points, rank, daily_points, squad, held, jokers, snapped, chai_until, chai_used) = {
        let mut conn = store.lock();
        let chai_used = use_chai && clashes_open && cards::use_chai(&mut conn, id, now)?;
        let held = stones::holders(&conn)?
            .into_iter()
            .filter_map(|(stone, holder)| (holder == Some(id)).then_some(stone))
            .collect::<Vec<_>>();
        (
            score::member_total(&conn, id)?,
            score::member_rank(&conn, id)?,
            score::daily_cap_used(&conn, id, now)?,
            member_badge(&conn, id, super::squads_enabled())?,
            held,
            cards::held(&conn, id)?,
            cards::has_snapped(&conn, id)?,
            cards::chai_until(&conn, id, now)?,
            chai_used,
        )
    };
    let side = squad.as_ref().map_or("Solo", |b| b.name.as_str());
    let rank_line = rank.map_or_else(|| "Unranked".to_owned(), |i| format!("#{i} solo"));
    let mut copy = format!("**Your Doomsday card** · {rank_line} · {points} pts · {side}");
    if snapped {
        copy.push_str(" · ✨ **Snapper**");
    }
    if matches!(phase, Phase::Running | Phase::Final) {
        copy.push_str(&format!(
            "\nToday's cap · {daily_points}/{}",
            score::DAILY_CAP
        ));
    }
    if !held.is_empty() {
        let names = held
            .iter()
            .map(|stone| stone.name())
            .collect::<Vec<_>>()
            .join(", ");
        copy.push_str(&format!("\n💎 {names}"));
    }
    if clashes_open && let Some(until) = chai_until {
        copy.push_str(&format!(
            "\n☕ {} Stones protected until <t:{until}:t>.",
            if chai_used {
                "Chai time!"
            } else {
                "Chai Break active."
            }
        ));
    } else if use_chai {
        copy.push_str(if clashes_open {
            "\n☕ Grab a Chai Break card to use it."
        } else {
            "\n☕ Chai Break is available while Stone Clashes are open."
        });
    }
    if !jokers.is_empty() {
        copy.push_str(&format!("\n🎴 **Jokers · {}/3**", jokers.len()));
        for &joker in &jokers {
            copy.push_str(&format!(
                "\n{} **{}** · {}",
                joker.emoji(),
                joker.name(),
                joker.effect()
            ));
        }
        if jokers.iter().any(|&joker| joker != Joker::ChaiBreak) {
            copy.push_str("\nMummy, Jio and Restart play automatically in Clashes.");
        }
    }
    let chai_ready = clashes_open && chai_until.is_none() && jokers.contains(&Joker::ChaiBreak);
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
        art::member_inventory(&person, points, rank.unwrap_or(0), &held, &jokers, snapped)
    })
    .await?;
    Ok((
        copy,
        image.map(|png| CreateAttachment::bytes(png, "doomsday-card.png")),
        chai_ready,
    ))
}

struct Standings {
    solo: Vec<(u64, i64)>,
    squads: Vec<(art::SquadBadge, i64)>,
    holders: Vec<(super::Stone, Option<u64>)>,
    badges: BTreeMap<u64, Option<art::SquadBadge>>,
    jokers: BTreeMap<u64, Vec<Joker>>,
}

impl Standings {
    fn read(conn: &Connection, squads_enabled: bool) -> rusqlite::Result<Self> {
        let solo = score::top_members(conn, None, 4)?;
        let squads = if squads_enabled {
            score::squad_totals(conn)?
                .into_iter()
                .take(4)
                .map(|(s, pts)| (badge(s), pts))
                .collect()
        } else {
            Vec::new()
        };
        let holders = stones::holders(conn)?;
        let ids: BTreeSet<_> = solo
            .iter()
            .map(|&(id, _)| id)
            .chain(holders.iter().filter_map(|&(_, id)| id))
            .collect();
        let badges = ids
            .into_iter()
            .map(|id| Ok((id, member_badge(conn, id, squads_enabled)?)))
            .collect::<rusqlite::Result<_>>()?;
        let jokers = solo
            .iter()
            .map(|&(id, _)| Ok((id, cards::held(conn, id)?)))
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self {
            solo,
            squads,
            holders,
            badges,
            jokers,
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
        jokers,
    } = Standings::read(&store.lock(), super::squads_enabled())?;
    let people: BTreeMap<_, _> = futures::future::join_all(
        badges
            .into_iter()
            .map(|(id, badge)| async move { (id, profile(ctx, id, badge).await) }),
    )
    .await
    .into_iter()
    .collect();
    let solo_art: Vec<_> = solo
        .iter()
        .filter_map(|&(id, score)| Some((people.get(&id)?.clone(), score)))
        .collect();
    let holders: Vec<_> = holders
        .into_iter()
        .map(|(stone, id)| (stone, id.and_then(|id| people.get(&id)).cloned()))
        .collect();
    let mut copy = String::from("**Doomsday standings**");
    if let Some((person, points)) = solo_art.first() {
        copy.push_str(&format!("\n🥇 Solo lead · {} · {points} pts", person.name));
    } else {
        copy.push_str("\nThe solo board is waiting for its first points.");
    }
    if let Some((badge, points)) = squads.first() {
        copy.push_str(&format!("\n🫂 Squad lead · {} · {points} pts", badge.name));
    }
    for (id, _) in solo {
        if let (Some(person), Some(hand)) = (people.get(&id), jokers.get(&id))
            && !hand.is_empty()
        {
            let names = hand
                .iter()
                .map(|card| format!("{} {}", card.emoji(), card.name()))
                .collect::<Vec<_>>()
                .join(", ");
            copy.push_str(&format!("\n🎴 {} · {names}", person.name));
        }
    }
    let image =
        tokio::task::spawn_blocking(move || art::standings(&solo_art, &squads, &holders)).await?;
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
        let message = CreateMessage::new()
            .allowed_mentions(CreateAllowedMentions::new())
            .components(vec![CreateActionRow::Buttons(vec![event_button()])]);
        let (text, pages) = match self {
            Self::Launch => ("🛡️ **Doomsday is live!** Chalo, the hunt begins.".to_owned(), 1..=art::RULE_PAGES),
            Self::SquadsOpen => (format!(
                "🫂 **Squads are open!** Tap **Doomsday → Squads** and invite friends. Up to {} per squad.",
                super::squad_size(),
            ), 5..=5),
            Self::Release => (
                "🎬 **It's release day!** Use spoiler rooms or tag plot talk. Baaki log bhi dekhenge!".to_owned(),
                6..=6,
            ),
            Self::Daily(_) => {
                let (text, image) = standings(ctx).await?;
                return Ok(message.content(text).add_files(image));
            }
        };
        let rendered = tokio::task::spawn_blocking(move || {
            pages
                .map(|page| (page, rule_attachment(page)))
                .collect::<Vec<_>>()
        })
        .await?;
        let mut message = message.content(text);
        for (page, image) in rendered {
            let mut panel = CreateEmbed::new().description(rule_caption(page, super::squads_enabled()));
            if let Some(image) = image {
                panel = panel.image(format!("attachment://{}", image.filename));
                message = message.add_file(image);
            }
            message = message.add_embed(panel);
        }
        Ok(message)
    }
}

fn due_notices(now: i64, start: i64, squads_at: Option<i64>, release: i64, end: i64) -> Vec<Notice> {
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
    if squads_at.is_some_and(|opens_at| now >= opens_at) {
        due.push(Notice::SquadsOpen);
    }
    // The first standings wait for a day with play in it: an event switched on
    // after 21:00 would otherwise open with an empty table.
    let started_before_standings = start + offset < day * 86_400 + 21 * 3600;
    if local.rem_euclid(86_400) >= 21 * 3600 && started_before_standings {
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
        super::squads_enabled().then(super::squads_at),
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
    fn rule_navigation_stays_inside_the_six_page_series() {
        assert_eq!(guide_page("dd:guide"), Some(1));
        for page in 1..=art::RULE_PAGES {
            assert_eq!(guide_page(&format!("dd:guide:{page}")), Some(page));
        }
        assert_eq!(guide_page("dd:guide:0"), None);
        assert_eq!(guide_page("dd:guide:7"), None);
        assert_eq!(guide_page(CHAI_BUTTON), None);
        for page in 1..=art::RULE_PAGES {
            assert!(!rule_caption(page, false).to_lowercase().contains("squad"));
        }
        assert!(rule_caption(5, false).contains("up to 500 each"));
        assert!(rule_caption(6, false).contains(LIVE_STATS));
        assert!(rule_caption(5, true).contains("Squads & Final Battle"));
    }

    #[test]
    fn notices_follow_the_ist_day_and_event_window() {
        let time = |input| crate::channels::discord::month::parse_ist(input).unwrap();
        let start = time("2026-12-12 20:00");
        let squads = time("2026-12-19 20:00");
        let release = time("2026-12-18 00:00");
        let end = time("2027-01-01 00:00");
        let due = |now| due_notices(now, start, Some(squads), release, end);
        assert!(due(start - 1).is_empty());
        assert_eq!(due(start), vec![Notice::Launch]);
        assert_eq!(due(release), vec![Notice::Launch, Notice::Release]);
        assert_eq!(due(release + 86_400), vec![Notice::Launch]);
        assert_eq!(due(squads), vec![Notice::Launch, Notice::SquadsOpen]);
        assert_eq!(due_notices(squads, start, None, release, end), vec![Notice::Launch]);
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
