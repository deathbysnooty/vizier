//! Pick public raid rooms and reconcile Doom's channel renames with Discord.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use anyhow::Context as _;
use chrono::{DateTime, Timelike, Utc};
use rand::prelude::IteratorRandom;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serenity::all::{
    Channel, ChannelId, ChannelType, Context, EditChannel, Guild, GuildChannel, GuildId, HttpError,
    PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId, StatusCode, UserId,
};

use super::super::super::{msglog, stats};
use super::super::{channel as announcement_channel, control, db};
use super::discord;

const PREFIX: &str = "🔒doom-";
const MAX_HELD: u8 = 3;
/// What a taken channel loses for the locked roles (owner, 10 Dec: read-only).
const LOCKED: Permissions = Permissions::SEND_MESSAGES
    .union(Permissions::SEND_MESSAGES_IN_THREADS)
    .union(Permissions::CREATE_PUBLIC_THREADS)
    .union(Permissions::CREATE_PRIVATE_THREADS)
    .union(Permissions::ADD_REACTIONS);
/// The aam aadmi role, locked out with @everyone unless the panel says otherwise.
const AAM_AADMI: u64 = 1_516_527_865_070_489_722;

/// Roles a taken channel is made read-only for: @everyone always, plus
/// `VIZIER_DOOMSDAY_LOCK_ROLES` (default aam aadmi).
fn lock_roles(guild: u64) -> Vec<u64> {
    let mut roles = vec![guild];
    match control::var("VIZIER_DOOMSDAY_LOCK_ROLES") {
        Some(value) => roles.extend(value.split(',').filter_map(|id| id.trim().parse::<u64>().ok())),
        None => roles.push(AAM_AADMI),
    }
    roles.retain(|&id| id != 0);
    roles.dedup();
    roles
}

/// The overwrite a role gets while Doom holds the channel.
fn locked_overwrite(had: Option<(u64, u64)>) -> (u64, u64) {
    let (allow, deny) = had.unwrap_or((0, 0));
    (allow & !LOCKED.bits(), deny | LOCKED.bits())
}

fn saved_locks(conn: &Connection, raid: i64) -> rusqlite::Result<Vec<(u64, bool, u64, u64)>> {
    let mut stmt = conn.prepare("SELECT role_id, had, allow, deny FROM dd_raid_locks WHERE raid_id = ?1")?;
    stmt.query_map(params![raid], |row| {
        Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? != 0, row.get::<_, i64>(2)? as u64, row.get::<_, i64>(3)? as u64))
    })?
    .collect()
}

/// Make a held channel read-only for the locked roles. The overwrites as they
/// were are saved first, once, so a retry never saves the locked state as the original.
async fn lock(ctx: &Context, holding: &Holding) -> anyhow::Result<()> {
    let store = db().context("Doomsday database unavailable")?;
    let id = ChannelId::new(holding.channel);
    let mut saved = saved_locks(&store.lock(), holding.raid)?;
    if saved.is_empty() {
        let Channel::Guild(channel) = discord(ctx.http.get_channel(id)).await? else { return Ok(()) };
        let conn = store.lock();
        for role in lock_roles(holding.guild) {
            let had = channel.permission_overwrites.iter().find_map(|o| {
                (o.kind == PermissionOverwriteType::Role(RoleId::new(role))).then_some((o.allow.bits(), o.deny.bits()))
            });
            let (allow, deny) = had.unwrap_or((0, 0));
            conn.execute(
                "INSERT OR IGNORE INTO dd_raid_locks (raid_id, role_id, had, allow, deny) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![holding.raid, role as i64, had.is_some() as i64, allow as i64, deny as i64],
            )?;
            saved.push((role, had.is_some(), allow, deny));
        }
    }
    for (role, had, allow, deny) in saved {
        let (allow, deny) = locked_overwrite(had.then_some((allow, deny)));
        let overwrite = PermissionOverwrite {
            allow: Permissions::from_bits_truncate(allow),
            deny: Permissions::from_bits_truncate(deny),
            kind: PermissionOverwriteType::Role(RoleId::new(role)),
        };
        if let Err(err) = discord(id.create_permission(&ctx.http, overwrite)).await {
            tracing::warn!(channel = holding.channel, role, %err, "doomsday: could not lock channel for role");
        }
    }
    Ok(())
}

/// Put the locked roles' overwrites back as they were before the takeover.
async fn unlock(ctx: &Context, holding: &Holding) -> anyhow::Result<()> {
    let store = db().context("Doomsday database unavailable")?;
    let id = ChannelId::new(holding.channel);
    let saved = saved_locks(&store.lock(), holding.raid)?;
    for (role, had, allow, deny) in saved {
        let result = if had {
            let overwrite = PermissionOverwrite {
                allow: Permissions::from_bits_truncate(allow),
                deny: Permissions::from_bits_truncate(deny),
                kind: PermissionOverwriteType::Role(RoleId::new(role)),
            };
            discord(id.create_permission(&ctx.http, overwrite)).await
        } else {
            discord(id.delete_permission(&ctx.http, PermissionOverwriteType::Role(RoleId::new(role)))).await
        };
        match result {
            Ok(()) => {}
            Err(err) if unknown_channel(&err) => {}
            Err(err) => return Err(err).context("could not unlock channel"),
        }
        store.lock().execute(
            "DELETE FROM dd_raid_locks WHERE raid_id = ?1 AND role_id = ?2",
            params![holding.raid, role as i64],
        )?;
    }
    Ok(())
}

pub(super) fn raid_channel(ctx: &Context, guild: GuildId, now: i64, except: Option<ChannelId>) -> Option<ChannelId> {
    let preferred = announcement_channel().map(ChannelId::new);
    let user = ctx.cache.current_user().id;
    let filter = ChannelFilter::new(false);
    let candidates = {
        let guild = ctx.cache.guild(guild)?;
        guild
            .channels
            .values()
            .filter(|channel| Some(channel.id) != except && filter.allows(&guild, channel, user))
            .map(|channel| (channel.id, channel.last_message_id))
            .collect::<Vec<_>>()
    };
    let activity = recent_channel_counts(now);
    candidates
        .into_iter()
        .max_by_key(|&(id, last)| {
            (
                activity.get(&id.get()).copied().unwrap_or_default(),
                Some(id) == preferred,
                last,
                Reverse(id),
            )
        })
        .map(|(id, _)| id)
}

/// Rank channels by the current IST hour and the 23 preceding hourly buckets.
fn recent_channel_counts(now: i64) -> HashMap<u64, i64> {
    let Some(db) = stats::db() else {
        return HashMap::new();
    };
    let Some(end) = DateTime::from_timestamp(now, 0) else {
        return HashMap::new();
    };
    let Some(start) = DateTime::from_timestamp(now.saturating_sub(23 * 3600), 0) else {
        return HashMap::new();
    };
    let end = end.with_timezone(&stats::ist());
    let start = start.with_timezone(&stats::ist());
    match channel_counts(
        &db.lock(),
        &start.format("%Y-%m-%d").to_string(),
        start.hour(),
        &end.format("%Y-%m-%d").to_string(),
        end.hour(),
    ) {
        Ok(counts) => counts,
        Err(err) => {
            tracing::warn!(%err, "doomsday: could not rank raid channels");
            HashMap::new()
        }
    }
}

fn channel_counts(
    conn: &Connection,
    start: &str,
    first_hour: u32,
    end: &str,
    last_hour: u32,
) -> rusqlite::Result<HashMap<u64, i64>> {
    conn.prepare(
        "SELECT channel_id, SUM(count) FROM msg_counts
         WHERE day BETWEEN ?1 AND ?3
           AND (day > ?1 OR hour >= ?2)
           AND (day < ?3 OR hour <= ?4)
         GROUP BY channel_id",
    )?
    .query_map(params![start, first_hour, end, last_hour], |r| {
        Ok((r.get::<_, i64>(0)? as u64, r.get(1)?))
    })?
    .collect()
}

struct ChannelFilter {
    excluded: HashSet<u64>,
    allowed: Option<HashSet<u64>>,
    permissions: Permissions,
}

impl ChannelFilter {
    fn new(takeover: bool) -> Self {
        let mut excluded: HashSet<_> = msglog::never_logged().into_iter().collect();
        excluded.extend(
            ["VIZIER_MOD_LOG_CHANNEL", "VIZIER_AUTOMOD_LOG_CHANNEL"]
                .into_iter()
                .filter_map(control::id),
        );
        let mut permissions = Permissions::VIEW_CHANNEL;
        let allowed = if takeover {
            permissions |= Permissions::MANAGE_CHANNELS;
            excluded.extend(control::ids("VIZIER_ANNOUNCE_CHANNELS"));
            excluded.extend(protected_channels());
            control::var("VIZIER_DOOMSDAY_TAKE_CHANNELS").map(|value| value.split(',').filter_map(|id| id.trim().parse().ok()).collect())
        } else {
            permissions |= Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES;
            None
        };
        Self {
            excluded,
            allowed,
            permissions,
        }
    }

    fn allows(&self, guild: &Guild, channel: &GuildChannel, bot: UserId) -> bool {
        let id = channel.id.get();
        if channel.kind != ChannelType::Text
            || channel.name.starts_with(PREFIX)
            || channel.nsfw
            || self.excluded.contains(&id)
            || self.allowed.as_ref().is_some_and(|allowed| !allowed.contains(&id))
            || guild.rules_channel_id == Some(channel.id)
            || guild.public_updates_channel_id == Some(channel.id)
            || guild.safety_alerts_channel_id == Some(channel.id)
            || protected_name(&channel.name)
            || channel.parent_id.is_some_and(|parent| {
                self.excluded.contains(&parent.get())
                    || guild
                        .channels
                        .get(&parent)
                        .is_some_and(|entry| protected_name(&entry.name))
            })
        {
            return false;
        }
        let everyone = guild.id.everyone_role();
        let Some(role) = guild.roles.get(&everyone) else {
            return false;
        };
        let public = role.permissions.contains(Permissions::ADMINISTRATOR)
            || channel
                .permission_overwrites
                .iter()
                .find(|overwrite| overwrite.kind == PermissionOverwriteType::Role(everyone))
                .map_or(role.permissions, |overwrite| {
                    (role.permissions - overwrite.deny) | overwrite.allow
                })
                .contains(Permissions::VIEW_CHANNEL);
        public
            && (guild.owner_id == bot
                || guild
                    .members
                    .get(&bot)
                    .is_some_and(|member| guild.user_permissions_in(channel, member).contains(self.permissions)))
    }
}

/// Channels Doom may never take, whatever else is set. Owner, 10 Dec: the main
/// chat (🥳chatting-hori) is never locked.
const MAIN_CHAT: u64 = 1516492867642593443;

fn protected_channels() -> Vec<u64> {
    let mut ids = control::var("VIZIER_DOOMSDAY_PROTECT_CHANNELS")
        .map(|value| value.split(',').filter_map(|id| id.trim().parse().ok()).collect::<Vec<u64>>())
        .unwrap_or_default();
    ids.push(MAIN_CHAT);
    ids
}

fn protected_name(name: &str) -> bool {
    name.split(|ch: char| !ch.is_ascii_alphanumeric()).any(|part| {
        matches!(
            part.to_ascii_lowercase().as_str(),
            "rule"
                | "rules"
                | "announce"
                | "announcement"
                | "announcements"
                | "news"
                | "mod"
                | "mods"
                | "modlog"
                | "modlogs"
                | "modmail"
                | "moderator"
                | "moderators"
                | "moderation"
                | "admin"
                | "admins"
                | "staff"
        )
    }) || name.eq_ignore_ascii_case("safe-corner")
}

fn locked_name(old: &str) -> String {
    let mut name = PREFIX.to_string();
    let mut used = PREFIX.encode_utf16().count();
    for ch in old.chars() {
        used += ch.len_utf16();
        if used > 100 {
            break;
        }
        name.push(ch);
    }
    name
}

struct Holding {
    raid: i64,
    guild: u64,
    channel: u64,
    old_name: String,
    locked_name: String,
    state: String,
}

impl Holding {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            raid: row.get(0)?,
            channel: row.get::<_, i64>(1)? as u64,
            old_name: row.get(2)?,
            locked_name: row.get(3)?,
            state: row.get(4)?,
            guild: row.get::<_, i64>(5)? as u64,
        })
    }
}

fn holding_for(conn: &Connection, raid: i64) -> rusqlite::Result<Option<Holding>> {
    conn.query_row(
        "SELECT raid_id, channel_id, old_name, locked_name, state, guild_id
         FROM dd_raid_takeovers WHERE raid_id = ?1",
        [raid],
        Holding::from_row,
    )
    .optional()
}

fn active_holdings(conn: &Connection, snap_only: bool) -> rusqlite::Result<Vec<Holding>> {
    conn.prepare(
        "SELECT raid_id, channel_id, old_name, locked_name, state, guild_id
         FROM dd_raid_takeovers AS t WHERE state IN ('reserved', 'held', 'unverified')
         AND (NOT ?1 OR EXISTS (SELECT 1 FROM dd_raid_snap_release WHERE raid_id = t.raid_id))
         ORDER BY taken_at DESC, raid_id DESC",
    )?
    .query_map([snap_only], Holding::from_row)?
    .collect()
}

pub(super) fn queue_snap_release(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO dd_raid_snap_release (raid_id)
         SELECT raid_id FROM dd_raid_takeovers WHERE state IN ('reserved', 'held', 'unverified')",
        [],
    )?;
    Ok(())
}

fn queued_for_snap(conn: &Connection, raid: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dd_raid_snap_release WHERE raid_id = ?1)",
        [raid],
        |row| row.get(0),
    )
}

fn reserve_take(
    conn: &Connection,
    raid: i64,
    guild: u64,
    channel: u64,
    old_name: &str,
    now: i64,
) -> rusqlite::Result<Option<Holding>> {
    if no_effect(conn, raid)? {
        return Ok(None);
    }
    conn.execute(
        "INSERT INTO dd_raid_takeovers (raid_id, guild_id, channel_id, old_name, locked_name, taken_at, state)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, 'reserved'
         WHERE (SELECT COUNT(*) FROM dd_raid_takeovers WHERE state IN ('reserved', 'held', 'unverified')) < ?7
         ON CONFLICT DO NOTHING",
        params![
            raid,
            guild as i64,
            channel as i64,
            old_name,
            locked_name(old_name),
            now,
            MAX_HELD
        ],
    )?;
    let holding = holding_for(conn, raid)?;
    if holding.is_none() {
        remember_no_effect(conn, raid)?;
    }
    Ok(holding)
}

fn claim_restore(conn: &Connection, guild: u64, raid: i64) -> rusqlite::Result<Option<Holding>> {
    if no_effect(conn, raid)? {
        return Ok(None);
    }
    conn.execute(
        "UPDATE dd_raid_takeovers SET release_raid_id = ?1 WHERE raid_id = (
            SELECT raid_id FROM dd_raid_takeovers AS t
            WHERE guild_id = ?2 AND raid_id < ?1 AND state = 'held' AND release_raid_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM dd_raid_snap_release WHERE raid_id = t.raid_id)
            ORDER BY taken_at DESC, raid_id DESC LIMIT 1
         ) AND NOT EXISTS (SELECT 1 FROM dd_raid_takeovers WHERE release_raid_id = ?1)",
        params![raid, guild as i64],
    )?;
    let holding = conn
        .query_row(
            "SELECT raid_id, channel_id, old_name, locked_name, state, guild_id
             FROM dd_raid_takeovers AS t WHERE release_raid_id = ?1 AND guild_id = ?2
             AND NOT EXISTS (SELECT 1 FROM dd_raid_snap_release WHERE raid_id = t.raid_id)",
            params![raid, guild as i64],
            Holding::from_row,
        )
        .optional()?;
    if holding.is_none() {
        remember_no_effect(conn, raid)?;
    }
    Ok(holding)
}

fn no_effect(conn: &Connection, raid: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dd_raid_no_channel_effect WHERE raid_id = ?1)",
        [raid],
        |row| row.get(0),
    )
}

fn remember_no_effect(conn: &Connection, raid: i64) -> rusqlite::Result<()> {
    conn.execute("INSERT OR IGNORE INTO dd_raid_no_channel_effect VALUES (?1)", [raid])?;
    Ok(())
}

fn set_state(conn: &Connection, raid: i64, state: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE dd_raid_takeovers SET state = ?1 WHERE raid_id = ?2",
        params![state, raid],
    )?;
    Ok(())
}

fn mark_held(conn: &Connection, raid: i64, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE dd_raid_takeovers SET state = 'held', taken_at = ?2 WHERE raid_id = ?1 AND state = 'reserved'",
        params![raid, now],
    )?;
    Ok(())
}

pub(super) fn taken_channels(conn: &Connection) -> rusqlite::Result<Vec<u64>> {
    Ok(active_holdings(conn, false)?
        .into_iter()
        .filter(|entry| entry.state == "held")
        .map(|entry| entry.channel)
        .collect())
}

pub(super) async fn take(ctx: &Context, guild: GuildId, raid: i64, now: i64) -> anyhow::Result<Option<String>> {
    let store = db().context("Doomsday database unavailable")?;
    let filter = ChannelFilter::new(true);
    let saved = {
        let conn = store.lock();
        if no_effect(&conn, raid)? || queued_for_snap(&conn, raid)? {
            return Ok(None);
        }
        holding_for(&conn, raid)?
    };
    let retry = saved.is_some();
    let holding = if let Some(saved) = saved {
        saved
    } else {
        let active = active_holdings(&store.lock(), false)?;
        if active.len() >= usize::from(MAX_HELD) {
            remember_no_effect(&store.lock(), raid)?;
            return Ok(None);
        }
        let bot = ctx.cache.current_user().id;
        let picked = {
            let guild = ctx.cache.guild(guild).context("Doomsday guild unavailable")?;
            guild
                .channels
                .values()
                .filter(|channel| {
                    !channel.name.starts_with(PREFIX)
                        && !active.iter().any(|entry| entry.channel == channel.id.get())
                        && filter.allows(&guild, channel, bot)
                })
                .choose(&mut rand::rng())
                .map(|channel| (channel.id.get(), channel.name.clone()))
        };
        let Some((channel, name)) = picked else {
            remember_no_effect(&store.lock(), raid)?;
            return Ok(None);
        };
        let Some(holding) = reserve_take(&store.lock(), raid, guild.get(), channel, &name, now)? else {
            return Ok(None);
        };
        holding
    };
    let taken = match holding.state.as_str() {
        "held" => true,
        "reserved" => {
            let state = match rename(ctx, &holding, Some(&filter)).await? {
                RenameResult::Applied => "held",
                // A prior edit might have succeeded before a timeout or restart.
                // Keep its name for cleanup even when Discord denies a new read.
                RenameResult::Unverified if retry => "unverified",
                RenameResult::Skipped | RenameResult::Unverified => "abandoned",
            };
            if state == "held" {
                mark_held(&store.lock(), holding.raid, Utc::now().timestamp())?;
            } else {
                set_state(&store.lock(), holding.raid, state)?;
            }
            state == "held"
        }
        _ => false,
    };
    if taken && let Err(err) = lock(ctx, &holding).await {
        tracing::warn!(channel = holding.channel, %err, "doomsday: channel renamed but not locked");
    }
    Ok(taken.then_some(holding.old_name))
}

pub(super) async fn liberate(ctx: &Context, guild: GuildId, raid: i64) -> anyhow::Result<Option<String>> {
    let store = db().context("Doomsday database unavailable")?;
    let holding = claim_restore(&store.lock(), guild.get(), raid)?;
    let Some(holding) = holding else {
        return Ok(None);
    };
    let restored = match holding.state.as_str() {
        "restored" => true,
        "held" => restore(ctx, &holding).await?,
        _ => false,
    };
    Ok(restored.then_some(holding.old_name))
}

async fn restore(ctx: &Context, holding: &Holding) -> anyhow::Result<bool> {
    let store = db().context("Doomsday database unavailable")?;
    // Permissions first: a channel must never stay read-only after it is freed.
    unlock(ctx, holding).await?;
    let restored = matches!(rename(ctx, holding, None).await?, RenameResult::Applied);
    set_state(
        &store.lock(),
        holding.raid,
        if restored { "restored" } else { "abandoned" },
    )?;
    Ok(restored)
}

/// Returns whether the caller should retry cleanup.
pub(super) async fn release_all(ctx: &Context, snap_only: bool) -> bool {
    let Some(store) = db() else { return false };
    let holdings = match active_holdings(&store.lock(), snap_only) {
        Ok(holdings) => holdings,
        Err(err) => {
            tracing::warn!(%err, "doomsday: could not read channels to restore");
            return true;
        }
    };
    let outcomes = futures::future::join_all(holdings.iter().map(|holding| restore(ctx, holding))).await;
    let mut retry = false;
    for (holding, outcome) in holdings.iter().zip(outcomes) {
        if let Err(err) = outcome {
            tracing::warn!(%err, channel = holding.channel, "doomsday: channel restore will be retried");
            retry = true;
        }
    }
    retry
}

#[derive(Debug, PartialEq, Eq)]
enum Rename {
    Apply,
    Already,
    Skip,
}

fn change_name(current: &str, from: &str, to: &str) -> Rename {
    if current == to {
        Rename::Already
    } else if current == from {
        Rename::Apply
    } else {
        Rename::Skip
    }
}

fn unknown_channel(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<serenity::Error>(),
        Some(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
            if response.error.code == 10003
    )
}

fn takeover_denied(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<serenity::Error>(),
        Some(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
            if response.status_code == StatusCode::FORBIDDEN || response.error.code == 50035
    )
}

enum RenameResult {
    Applied,
    Skipped,
    Unverified,
}

async fn rename(ctx: &Context, holding: &Holding, take: Option<&ChannelFilter>) -> anyhow::Result<RenameResult> {
    let id = ChannelId::new(holding.channel);
    // The cache can still hold the old name after the edit or after a retry.
    let channel = match discord(ctx.http.get_channel(id)).await {
        Ok(Channel::Guild(channel)) if channel.guild_id.get() == holding.guild => channel,
        Ok(_) => return Ok(RenameResult::Skipped),
        Err(err) if unknown_channel(&err) => return Ok(RenameResult::Skipped),
        Err(err) if take.is_some() && takeover_denied(&err) => {
            tracing::warn!(channel = holding.channel, %err, "doomsday: takeover channel unavailable");
            return Ok(RenameResult::Unverified);
        }
        Err(err) => return Err(err).context("could not check channel name"),
    };

    let (from, to) = if take.is_some() {
        (&holding.old_name, &holding.locked_name)
    } else {
        (&holding.locked_name, &holding.old_name)
    };
    match change_name(&channel.name, from, to) {
        Rename::Already => return Ok(RenameResult::Applied),
        Rename::Skip => return Ok(RenameResult::Skipped),
        Rename::Apply => {}
    }

    if let Some(filter) = take {
        let guild = ctx
            .cache
            .guild(channel.guild_id)
            .context("Doomsday guild unavailable")?;
        if !filter.allows(&guild, &channel, ctx.cache.current_user().id) {
            return Ok(RenameResult::Skipped);
        }
    }
    let reason = if take.is_some() {
        "Doomsday raid takeover"
    } else {
        "Doomsday channel restored"
    };
    match discord(id.edit(&ctx.http, EditChannel::new().name(to).audit_log_reason(reason))).await {
        Ok(edited) => {
            anyhow::ensure!(edited.name == *to, "Discord returned a different channel name");
            Ok(RenameResult::Applied)
        }
        Err(err) if unknown_channel(&err) => Ok(RenameResult::Skipped),
        Err(err) if take.is_some() && takeover_denied(&err) => {
            tracing::warn!(channel = holding.channel, %err, "doomsday: takeover rename denied");
            Ok(RenameResult::Skipped)
        }
        Err(err) => Err(err).context("could not rename channel"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::doomsday::memory;

    #[test]
    fn lock_denies_talking_and_keeps_everything_else() {
        let send = Permissions::SEND_MESSAGES.bits();
        let view = Permissions::VIEW_CHANNEL.bits();
        let attach = Permissions::ATTACH_FILES.bits();
        assert_eq!(locked_overwrite(None), (0, LOCKED.bits()));
        let (allow, deny) = locked_overwrite(Some((send | view, attach)));
        assert_eq!(allow, view);
        assert_eq!(deny, attach | LOCKED.bits());
        assert_eq!(lock_roles(42)[0], 42);
        assert!(lock_roles(42).contains(&AAM_AADMI));
    }

    #[test]
    fn newest_held_channel_is_claimed_once_per_winning_raid() {
        let conn = memory();
        for (raid, channel) in [(1, 101), (2, 102), (3, 103)] {
            reserve_take(&conn, raid, 10, channel, "chat", 10).unwrap().unwrap();
            set_state(&conn, raid, "held").unwrap();
        }
        assert!(reserve_take(&conn, 4, 10, 104, "full", 11).unwrap().is_none());
        assert_eq!(taken_channels(&conn).unwrap(), [103, 102, 101]);

        assert_eq!(claim_restore(&conn, 10, 5).unwrap().unwrap().channel, 103);
        set_state(&conn, 3, "restored").unwrap();
        assert_eq!(claim_restore(&conn, 10, 5).unwrap().unwrap().channel, 103);
        assert_eq!(claim_restore(&conn, 10, 6).unwrap().unwrap().channel, 102);
        assert_eq!(taken_channels(&conn).unwrap(), [102, 101]);
        assert!(reserve_take(&conn, 7, 10, 102, "same room", 12).unwrap().is_none());
        assert!(reserve_take(&conn, 4, 10, 103, "full", 12).unwrap().is_none());
        assert!(reserve_take(&conn, 8, 10, 103, "chat", 12).unwrap().is_some());
    }

    #[test]
    fn a_win_without_a_local_holding_cannot_free_a_later_one_on_retry() {
        let conn = memory();
        reserve_take(&conn, 1, 10, 101, "chat", 10).unwrap().unwrap();
        set_state(&conn, 1, "held").unwrap();
        assert!(claim_restore(&conn, 20, 2).unwrap().is_none());

        reserve_take(&conn, 4, 20, 201, "general", 12).unwrap().unwrap();
        set_state(&conn, 4, "held").unwrap();
        assert!(claim_restore(&conn, 20, 2).unwrap().is_none());
        assert!(claim_restore(&conn, 20, 3).unwrap().is_none());
        assert_eq!(claim_restore(&conn, 10, 5).unwrap().unwrap().channel, 101);
        assert_eq!(claim_restore(&conn, 20, 6).unwrap().unwrap().channel, 201);
    }

    #[test]
    fn liberation_orders_by_confirmed_rename_when_a_takeover_is_retried() {
        let conn = memory();
        reserve_take(&conn, 1, 10, 101, "chat", 10).unwrap().unwrap();
        reserve_take(&conn, 2, 10, 102, "movies", 20).unwrap().unwrap();
        mark_held(&conn, 2, 21).unwrap();
        mark_held(&conn, 1, 22).unwrap();
        mark_held(&conn, 2, 23).unwrap();
        assert_eq!(taken_channels(&conn).unwrap(), [101, 102]);
        assert_eq!(claim_restore(&conn, 10, 3).unwrap().unwrap().channel, 101);
    }

    #[test]
    fn doomsday_snap_restore_retries_only_takeovers_active_at_the_snap() {
        let conn = memory();
        reserve_take(&conn, 1, 10, 101, "chat", 10).unwrap().unwrap();
        reserve_take(&conn, 2, 10, 102, "movies", 20).unwrap().unwrap();
        mark_held(&conn, 1, 11).unwrap();
        assert_eq!(claim_restore(&conn, 10, 3).unwrap().unwrap().channel, 101);

        let tx = conn.unchecked_transaction().unwrap();
        queue_snap_release(&tx).unwrap();
        tx.commit().unwrap();
        assert!(queued_for_snap(&conn, 1).unwrap());
        assert!(queued_for_snap(&conn, 2).unwrap());
        assert!(claim_restore(&conn, 10, 3).unwrap().is_none());
        assert!(claim_restore(&conn, 10, 4).unwrap().is_none());

        set_state(&conn, 1, "restored").unwrap();
        reserve_take(&conn, 5, 10, 101, "chat", 40).unwrap().unwrap();
        mark_held(&conn, 5, 41).unwrap();
        super::super::super::init(&conn).unwrap();
        let pending = active_holdings(&conn, true).unwrap();
        assert_eq!(pending.iter().map(|holding| holding.raid).collect::<Vec<_>>(), [2]);
        assert_eq!(claim_restore(&conn, 10, 6).unwrap().unwrap().raid, 5);
    }

    #[test]
    fn rename_round_trip_recovers_after_either_discord_edit() {
        let conn = memory();
        let original = format!("general-{}", "🎬".repeat(40));
        let first = reserve_take(&conn, 1, 10, 101, &original, 1).unwrap().unwrap();
        let locked = first.locked_name.clone();
        assert!(locked.starts_with("🔒doom-general-"));
        assert!(locked.encode_utf16().count() <= 100);
        assert_eq!(change_name(&original, &first.old_name, &locked), Rename::Apply);
        assert!(taken_channels(&conn).unwrap().is_empty());

        let replay = reserve_take(&conn, 1, 10, 333, "other", 2).unwrap().unwrap();
        assert_eq!(replay.channel, 101);
        assert_eq!(
            change_name(&locked, &replay.old_name, &replay.locked_name),
            Rename::Already
        );
        set_state(&conn, 1, "held").unwrap();

        let release = claim_restore(&conn, 10, 2).unwrap().unwrap();
        assert_eq!(
            change_name(&locked, &release.locked_name, &release.old_name),
            Rename::Apply
        );
        let retry = claim_restore(&conn, 10, 2).unwrap().unwrap();
        assert_eq!(retry.old_name, original);
        assert_eq!(
            change_name(&original, &retry.locked_name, &retry.old_name),
            Rename::Already
        );
        assert_eq!(
            change_name("mods-new-name", &retry.locked_name, &retry.old_name),
            Rename::Skip
        );
        set_state(&conn, 1, "restored").unwrap();
        assert!(taken_channels(&conn).unwrap().is_empty());
    }

    #[test]
    fn busiest_channel_counts_cross_ist_midnight() {
        let conn = memory();
        conn.execute_batch(
            "CREATE TABLE msg_counts (channel_id INTEGER, day TEXT, hour INTEGER, count INTEGER);
             INSERT INTO msg_counts VALUES (101, '2026-12-12', 19, 91), (101, '2026-12-12', 20, 5),
                 (102, '2026-12-13', 12, 11), (101, '2026-12-13', 19, 3),
                 (101, '2026-12-13', 20, 99), (102, '2026-12-14', 12, 19);",
        )
        .unwrap();
        assert_eq!(
            channel_counts(&conn, "2026-12-12", 20, "2026-12-13", 19).unwrap(),
            HashMap::from([(101, 8), (102, 11)])
        );
    }
}
