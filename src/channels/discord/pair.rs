//! A random pairing of members, weighted towards recent chatters.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::{Days, NaiveDate, Utc};
use parking_lot::Mutex;
use rand::seq::IndexedRandom;
use rusqlite::Connection;
use serenity::all::{
    ChannelId, CommandInteraction, Context, CreateAllowedMentions, CreateCommand,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage,
    EditInteractionResponse, GuildId, InteractionContext, UserId,
};

use super::{control, roast, stats, weekly};
use crate::storage::VizierStorage;

const ACTIVITY_DAYS: u64 = 7;
/// How much likelier a recent chatter is to be picked than a quiet member.
const ACTIVE_WEIGHT: u32 = 5;
const COOLDOWN: Duration = Duration::from_secs(60);
const MEMBER_LOOKUP_BUDGET: Duration = Duration::from_secs(10);
const NOT_ENOUGH: &str =
    "I need at least two members who haven't used `/noroast`.";
const UNAVAILABLE: &str =
    "I couldn't check who's available for `/pair` right now. Try again in a bit.";

static LAST_USED: LazyLock<Mutex<HashMap<UserId, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const DUO_LINES: &[&str] = &[
    "make a good pair. The snack table is in excellent hands. 🍿",
    "are today's dream team for picking the next board game. 🎲",
    "make a great duo. Even the playlist put these two on shuffle together. 🎶",
];
const TRIO_LINES: &[&str] = &[
    "make a good pair with a bonus teammate to spice things up. 🌶️",
    "are a good pair with a surprise third. Better order extra fries. 🍟",
    "make a great trio. The bonus teammate gets to pick the team name. 🎨",
];
const QUARTET_LINES: &[&str] = &[
    "started as a good pair and ended up with a full game night table. 🎲",
    "make two good pairs. That's a whole relay team! 🏁",
    "make a great crew. The duo called for backup and got twice the snacks. 🍪",
];

pub(super) fn builder() -> CreateCommand {
    CreateCommand::new("pair")
        .description("Pick a random pair from the server, just for fun")
        .contexts(vec![InteractionContext::Guild])
}

fn claim_cooldown(user: UserId, now: Instant) -> bool {
    let mut last = LAST_USED.lock();
    last.retain(|_, used| now.duration_since(*used) < COOLDOWN);
    if let std::collections::hash_map::Entry::Vacant(entry) = last.entry(user) {
        entry.insert(now);
        return true;
    }
    false
}

fn group_size(roll: u16) -> usize {
    // Of 200 equally likely rolls, 8 make a quartet and 25 make a trio.
    match roll {
        0..8 => 4,
        8..33 => 3,
        _ => 2,
    }
}

/// Use today's India date and the preceding six dates, like the activity store.
fn active_members(
    conn: &Connection,
    today: NaiveDate,
    channels: &HashSet<u64>,
) -> rusqlite::Result<HashSet<u64>> {
    let since = today - Days::new(ACTIVITY_DAYS - 1);
    let mut stmt = conn.prepare(
        "SELECT DISTINCT user_id, channel_id FROM msg_counts
         WHERE day BETWEEN ?1 AND ?2 AND user_id > 0 AND count > 0",
    )?;
    let rows = stmt.query_map([since.to_string(), today.to_string()], |row| {
        Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
    })?;
    let mut active = HashSet::new();
    for row in rows {
        let (user, channel) = row?;
        if channels.contains(&channel) {
            active.insert(user);
        }
    }
    Ok(active)
}

fn eligible(user: u64, bot: bool, opted_out: &[u64]) -> bool {
    !bot && !opted_out.contains(&user)
}

fn pair_room(
    ctx: &Context,
    command: &CommandInteraction,
    guild_id: GuildId,
) -> Result<(ChannelId, HashSet<u64>), &'static str> {
    let Some(guild) = ctx.cache.guild(guild_id) else {
        return Err(UNAVAILABLE);
    };
    let find_channel = |id| {
        guild
            .channels
            .get(&id)
            .or_else(|| guild.threads.iter().find(|channel| channel.id == id))
    };
    let is_safe_corner = |id: ChannelId| {
        let name = find_channel(id).map_or("", |channel| &channel.name);
        weekly::is_safe_corner(id.get(), name)
    };
    let invocation = command.channel.as_ref();
    let invoking_name = invocation
        .and_then(|channel| channel.name.as_deref())
        .unwrap_or_default();
    let invoking_parent = invocation
        .and_then(|channel| channel.parent_id)
        .or_else(|| find_channel(command.channel_id).and_then(|channel| channel.parent_id));
    if weekly::is_safe_corner(command.channel_id.get(), invoking_name)
        || is_safe_corner(command.channel_id)
        || invoking_parent.is_some_and(is_safe_corner)
    {
        return Err("`/pair` is off in Safe Corner.");
    }

    let home = roast::channel();
    if home == 0 {
        return Err("The `/ship` room isn't available in this server.");
    }
    let home = ChannelId::new(home);
    let Some(destination) = find_channel(home) else {
        return Err("The `/ship` room isn't available in this server.");
    };
    if is_safe_corner(home) || destination.parent_id.is_some_and(is_safe_corner) {
        return Err("`/pair` can't post in Safe Corner.");
    }
    let excluded = control::ids("VIZIER_STATS_EXCLUDE_CHANNELS");
    let tracked = guild
        .channels
        .values()
        .chain(&guild.threads)
        .filter(|channel| !excluded.contains(&channel.id.get()))
        .filter(|channel| {
            !weekly::is_safe_corner(channel.id.get(), &channel.name)
                && !channel.parent_id.is_some_and(is_safe_corner)
        })
        .map(|channel| channel.id.get())
        .collect();
    Ok((home, tracked))
}

/// Everyone can be picked; recent chatters are [`ACTIVE_WEIGHT`] times as likely.
fn draw(
    people: &[(u64, bool)],
    active: &HashSet<u64>,
    opted_out: &[u64],
    wanted: usize,
) -> Vec<u64> {
    let pool: Vec<u64> = people
        .iter()
        .filter(|(id, bot)| eligible(*id, *bot, opted_out))
        .map(|(id, _)| *id)
        .collect();
    let weight = |id: &u64| if active.contains(id) { ACTIVE_WEIGHT } else { 1 };
    pool.sample_weighted(&mut rand::rng(), wanted.min(pool.len()), |id| weight(id))
        .map(|picked| picked.copied().collect())
        .unwrap_or_default()
}

/// The whole member list, a page at a time.
async fn everyone(ctx: &Context, guild: GuildId) -> serenity::Result<Vec<(u64, bool)>> {
    let mut people = Vec::new();
    let mut after = None;
    loop {
        let page = guild.members(&ctx.http, Some(1000), after).await?;
        let full = page.len() == 1000;
        after = page.last().map(|member| member.user.id);
        people.extend(page.iter().map(|m| (m.user.id.get(), m.user.bot)));
        if !full {
            return Ok(people);
        }
    }
}

async fn pick_members(
    ctx: &Context,
    guild: GuildId,
    channels: HashSet<u64>,
) -> anyhow::Result<Vec<UserId>> {
    let db = stats::db().ok_or_else(|| anyhow::anyhow!("activity database is unavailable"))?;
    let today = Utc::now().with_timezone(&stats::ist()).date_naive();
    let active =
        tokio::task::spawn_blocking(move || active_members(&db.lock(), today, &channels)).await??;
    let people = tokio::time::timeout(MEMBER_LOOKUP_BUDGET, everyone(ctx, guild)).await??;
    let wanted = group_size(rand::random_range(0..200));
    let picked = draw(&people, &active, &roast::optouts(), wanted);
    if picked.len() < 2 {
        return Ok(Vec::new());
    }
    Ok(picked.into_iter().map(UserId::new).collect())
}

fn announcement(members: &[UserId]) -> Option<String> {
    let lines = match members.len() {
        2 => DUO_LINES,
        3 => TRIO_LINES,
        4 => QUARTET_LINES,
        _ => return None,
    };
    let line = lines.choose(&mut rand::rng())?;
    let mentions: Vec<_> = members.iter().map(|id| format!("<@{}>", id)).collect();
    let (last, rest) = mentions.split_last()?;
    Some(format!(
        "{} and {} {}\n-# Just a joke. Use `/noroast` to stay out.",
        rest.join(", "),
        last,
        line
    ))
}

async fn whisper(ctx: &Context, command: &CommandInteraction, text: &str) {
    let response = CreateInteractionResponseMessage::new()
        .content(text)
        .ephemeral(true)
        .allowed_mentions(CreateAllowedMentions::new());
    let _ = command
        .create_response(&ctx.http, CreateInteractionResponse::Message(response))
        .await;
}

async fn finish(ctx: &Context, command: &CommandInteraction, text: impl Into<String>) {
    let response = EditInteractionResponse::new()
        .content(text)
        .allowed_mentions(CreateAllowedMentions::new());
    let _ = command.edit_response(&ctx.http, response).await;
}

pub(super) async fn command(
    ctx: &Context,
    storage: &Arc<VizierStorage>,
    agent_id: &str,
    command: &CommandInteraction,
) {
    let Some(guild) = command.guild_id else {
        whisper(ctx, command, "Use `/pair` in a server.").await;
        return;
    };
    if super::is_paused(storage, agent_id).await {
        whisper(ctx, command, "The bot is paused right now.").await;
        return;
    }
    if !roast::ship_on() {
        whisper(ctx, command, "`/pair` is switched off right now.").await;
        return;
    }
    let (home, channels) = match pair_room(ctx, command, guild) {
        Ok(room) => room,
        Err(reason) => return whisper(ctx, command, reason).await,
    };
    if !claim_cooldown(command.user.id, Instant::now()) {
        whisper(ctx, command, "You can use `/pair` once a minute.").await;
        return;
    }
    if command.defer_ephemeral(&ctx.http).await.is_err() {
        return;
    }
    let mut members = match pick_members(ctx, guild, channels).await {
        Ok(members) => members,
        Err(err) => {
            tracing::warn!("pair: could not check eligible members: {}", err);
            return finish(ctx, command, UNAVAILABLE).await;
        }
    };
    if super::is_paused(storage, agent_id).await {
        return finish(ctx, command, "The bot is paused right now.").await;
    }
    // A member may have opted out while Discord was checking the draw.
    let opted_out = roast::optouts();
    members.retain(|id| !opted_out.contains(&id.get()));
    let Some(text) = announcement(&members) else {
        return finish(ctx, command, NOT_ENOUGH).await;
    };

    let message = CreateMessage::new()
        .content(text)
        .allowed_mentions(CreateAllowedMentions::new());
    match home.send_message(&ctx.http, message).await {
        Ok(_) if command.channel_id == home => {
            let _ = command.delete_response(&ctx.http).await;
        }
        Ok(posted) => {
            finish(
                ctx,
                command,
                format!(
                    "Posted in <#{}>. [See the pair]({})",
                    home,
                    posted.id.link(home, Some(guild))
                ),
            )
            .await;
        }
        Err(err) => {
            tracing::warn!("pair: could not post in {}: {}", home, err);
            finish(
                ctx,
                command,
                format!("I couldn't post the pair in <#{}>.", home),
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_size_odds() {
        let mut counts = [0; 5];
        for roll in 0..200 {
            counts[group_size(roll)] += 1;
        }
        assert_eq!(counts, [0, 0, 167, 25, 8]);
    }

    #[test]
    fn bots_and_opted_out_members_are_ineligible() {
        let opted_out = [3, 4];
        assert!(eligible(1, false, &opted_out));
        assert!(!eligible(2, true, &opted_out));
        assert!(!eligible(3, false, &opted_out));
        assert!(!eligible(4, true, &opted_out));
    }

    #[test]
    fn quiet_members_can_be_picked_but_active_ones_come_up_more() {
        let people: Vec<(u64, bool)> = (1..=10).map(|id| (id, id == 10)).collect();
        let active = HashSet::from([1]);
        let mut seen = [0u32; 11];
        for _ in 0..4000 {
            let picked = draw(&people, &active, &[9], 2);
            assert_eq!(picked.len(), 2);
            assert_ne!(picked[0], picked[1]);
            picked.iter().for_each(|id| seen[*id as usize] += 1);
        }
        assert_eq!((seen[9], seen[10]), (0, 0));
        assert!(seen[2] > 0 && seen[1] > seen[2] * 2, "{seen:?}");
    }

    #[test]
    fn counted_chat_gives_one_pick_per_member_in_the_guild_and_window() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE msg_counts (user_id INTEGER, channel_id INTEGER, day TEXT, count INTEGER);
             INSERT INTO msg_counts VALUES
                (1, 10, '2026-11-26', 2), (1, 10, '2026-11-27', 3), (1, 11, '2026-12-02', 1),
                (2, 10, '2026-12-02', 1), (3, 10, '2026-11-25', 1), (4, 12, '2026-12-02', 1),
                (5, 10, '2026-12-03', 1), (6, 10, '2026-12-02', 0), (0, 10, '2026-12-02', 1);",
        )
        .unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let mut picks: Vec<_> = active_members(&conn, today, &HashSet::from([10, 11]))
            .unwrap()
            .into_iter()
            .collect();
        picks.sort_unstable();
        assert_eq!(picks, [1, 2]);
    }
}
