//! The Spoiler Shield for release week, plus Marvel week in the existing games.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use rusqlite::Connection;
use serenity::all::{
    Attachment, ButtonStyle, ChannelId, ChannelType, ComponentInteraction, Context, CreateActionRow, CreateAllowedMentions,
    CreateAttachment, CreateButton, CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage, EditAttachments,
    EditInteractionResponse, EditMessage, GuildChannel, GuildId, Message, MessageFlags, Permissions,
};
use serenity::http::HttpError;

use super::super::{admin_ids, allowed_channels, control, house, msglog, stats};
use super::{art, db, enabled, entry, marvel_week, release_at, spoiler_days, squads_enabled};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS dd_spoiler_notice (
    user_id INTEGER NOT NULL,
    ist_day INTEGER NOT NULL,
    PRIMARY KEY (user_id, ist_day)
);
CREATE TABLE IF NOT EXISTS dd_spoiler_hide (
    message_id INTEGER PRIMARY KEY,
    user_id INTEGER NOT NULL
);";

const PREFIX: &str = "dd:spoiler:";
const DEFAULT_SUBJECTS: &str = concat!(
    "Doomsday, Doctor Doom, Dr Doom, Victor von Doom, Doom, ",
    "Iron Man, Tony Stark, Captain America, Steve Rogers, Sam Wilson, Peggy Carter, Thor, Loki, ",
    "Spider-Man, Peter Parker, Wolverine, Deadpool, Black Panther, Shuri, T'Challa, TChalla, ",
    "Professor X, Charles Xavier, Magneto, Cyclops, Mystique, Nightcrawler, Gambit, Beast, ",
    "Fantastic Four, Mr Fantastic, Mister Fantastic, Reed Richards, Invisible Woman, Sue Storm, ",
    "Human Torch, Johnny Storm, Ben Grimm, Silver Surfer, Sentry, Yelena Belova, Yelena, Bucky Barnes, Bucky, ",
    "Winter Soldier, Doctor Strange, Dr Strange, Wanda Maximoff, Scarlet Witch, Hulk, Bruce Banner, ",
    "Thanos, Hawkeye, Black Widow, Ant-Man, Captain Marvel, Shang-Chi, Daredevil, Namor, Red Guardian, US Agent",
);
const CUES: &[&str] = &[
    "death",
    "deaths",
    "die",
    "dies",
    "died",
    "ending",
    "post credit",
    "post credits",
    "after credits",
    "mid credits",
    "cameo",
    "cameos",
    "twist",
    "twists",
    "kill",
    "killed",
    "kills",
    "returns",
    "returning",
];
const MAX_FILES: usize = 10;
const MAX_CONTENT: usize = 2000;
// Discord's Create Message endpoint caps the entire request at 25 MiB.
const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
const ATTACHED_TEXT: &str = "(message attached)";

static WARNED_PERMISSIONS: AtomicBool = AtomicBool::new(false);
static CDN: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);

fn in_window(on: bool, (start, end): (i64, i64), now: i64) -> bool {
    on && (start..end).contains(&now)
}

fn marvel_roll(on: bool, window: (i64, i64), now: i64, roll: u8) -> bool {
    in_window(on, window, now) && roll < 60
}

/// The themed branch's roll. Pickers retain their usual eligibility and fallback rules.
pub(in crate::channels::discord) fn prefer_marvel() -> bool {
    marvel_roll(enabled(), marvel_week(), Utc::now().timestamp(), rand::random_range(0..100))
}

fn shield_window(start: i64, days: i64) -> (i64, i64) {
    (start, start.saturating_add(days.saturating_mul(86_400)))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty())
}

fn contains_phrase(haystack: &[&str], phrase: &str) -> bool {
    let size = words(phrase).count();
    size != 0 && haystack.windows(size).any(|window| window.iter().copied().eq(words(phrase)))
}

/// Keep escaped delimiters, unmatched delimiters, and text in code visible to the detector.
fn visible_text(content: &str) -> (String, bool) {
    let bytes = content.as_bytes();
    let mut visible = String::new();
    let mut from = 0;
    let mut cursor = 0;
    let mut ticks = 0;
    let mut opening = None;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' if ticks == 0 => cursor += 2,
            b'`' => {
                let count = bytes[cursor..].iter().take_while(|&&b| b == b'`').count();
                if ticks == 0 {
                    ticks = count;
                } else if ticks == count {
                    ticks = 0;
                }
                cursor += count;
            }
            b'|' if ticks == 0 && bytes.get(cursor + 1) == Some(&b'|') => {
                if let Some(start) = opening.take() {
                    if start + 2 < cursor {
                        visible.push_str(&content[from..start]);
                        visible.push('\0');
                        from = cursor + 2;
                    }
                } else {
                    opening = Some(cursor);
                }
                cursor += 2;
            }
            _ => cursor += 1,
        }
    }
    visible.push_str(&content[from..]);
    (visible, from != 0)
}

fn explicit_spoiler(words: &[&str], has_tags: bool, has_visible_files: bool) -> bool {
    words.iter().enumerate().any(|(i, &word)| {
        matches!(word, "spoiler" | "spoilers")
            && !matches!(i.checked_sub(1).map(|prev| words[prev]), Some("no" | "without" | "avoid" | "use" | "using" | "any"))
            && !matches!(words.get(i + 1), Some(&("free" | "tag" | "tags" | "channel" | "channels" | "shield" | "policy" | "embargo")))
            && !words[..i].ends_with(&["not", "a"])
            && (!has_tags
                || has_visible_files
                || words[i + 1..].iter().any(|word| !matches!(*word, "warning" | "alert" | "ahead" | "inside" | "incoming")))
    })
}

fn looks_like_spoiler(content: &str, subjects: &str, has_visible_files: bool) -> bool {
    let (visible, has_tags) = visible_text(content);
    let lower = visible.to_lowercase();
    let mut visible_words = Vec::new();
    for part in lower.split('\0') {
        let from = visible_words.len();
        visible_words.extend(
            part.split_whitespace()
                .filter(|token| {
                    let token = token.trim_start_matches('<');
                    !token.starts_with("https://") && !token.starts_with("http://")
                })
                .flat_map(words),
        );
        if explicit_spoiler(&visible_words[from..], has_tags, has_visible_files) {
            return true;
        }
    }
    CUES.iter().any(|cue| contains_phrase(&visible_words, cue))
        && subjects.to_lowercase().split([',', '\n']).any(|subject| contains_phrase(&visible_words, subject))
}

fn allowed_room(id: u64, name: &str, configured: Option<u64>) -> bool {
    configured == Some(id) || name.to_ascii_lowercase().contains("spoiler")
}

async fn guild_channel(ctx: &Context, guild_id: GuildId, id: ChannelId) -> Option<GuildChannel> {
    let cached = ctx
        .cache
        .guild(guild_id)
        .and_then(|guild| guild.channels.get(&id).or_else(|| guild.threads.iter().find(|thread| thread.id == id)).cloned());
    if cached.is_some() {
        return cached;
    }
    id.to_channel(&ctx.http).await.ok()?.guild().filter(|room| room.guild_id == guild_id)
}

/// Threads inherit their parent's channel permissions and its spoiler exemption.
async fn outside_spoiler_rooms(ctx: &Context, guild: GuildId, channel: ChannelId) -> Option<GuildChannel> {
    let configured = control::id("VIZIER_DOOMSDAY_SPOILER_CHANNEL");
    let hidden = msglog::never_logged();
    if configured == Some(channel.get()) || hidden.contains(&channel.get()) {
        return None;
    }
    let room = guild_channel(ctx, guild, channel).await?;
    if allowed_room(room.id.get(), &room.name, configured) {
        return None;
    }
    let room = if matches!(room.kind, ChannelType::PublicThread | ChannelType::PrivateThread | ChannelType::NewsThread) {
        guild_channel(ctx, guild, room.parent_id?).await?
    } else {
        room
    };
    let id = room.id.get();
    let permitted = allowed_channels();
    if allowed_room(id, &room.name, configured)
        || hidden.contains(&id)
        || room.parent_id.is_some_and(|id| hidden.contains(&id.get()))
        || (!permitted.is_empty() && !permitted.contains(&id) && !permitted.contains(&channel.get()))
    {
        return None;
    }
    Some(room)
}

async fn bot_permissions(ctx: &Context, guild_id: GuildId, room: &GuildChannel) -> Option<Permissions> {
    let bot = ctx.cache.current_user().id;
    let member = guild_id.member(ctx, bot).await.ok()?;
    Some(ctx.cache.guild(guild_id)?.user_permissions_in(room, &member))
}

fn warn_permissions() {
    if !WARNED_PERMISSIONS.swap(true, Ordering::Relaxed) {
        tracing::warn!("doomsday: Spoiler Shield needs Manage Messages in the channel");
    }
}

fn missing_discord_permissions(err: &serenity::Error) -> bool {
    matches!(err, serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) if response.error.code == 50013)
}

fn ist_day(now: i64) -> i64 {
    (now + i64::from(stats::ist().local_minus_utc())).div_euclid(86_400)
}

fn claim_notice(conn: &Connection, user: u64, day: i64) -> rusqlite::Result<bool> {
    conn.execute("INSERT OR IGNORE INTO dd_spoiler_notice (user_id, ist_day) VALUES (?1, ?2)", (user as i64, day)).map(|rows| rows == 1)
}

fn release_notice(conn: &Connection, user: u64, day: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM dd_spoiler_notice WHERE user_id=?1 AND ist_day=?2", (user as i64, day))?;
    Ok(())
}

fn return_notice(user: u64, day: i64) {
    if let Some(store) = db()
        && let Err(err) = release_notice(&store.lock(), user, day)
    {
        tracing::warn!(%err, "doomsday: couldn't release the spoiler notice");
    }
}

async fn notice(msg: &Message, day: i64) -> Option<CreateAttachment> {
    let store = db()?;
    let user = msg.author.id.get();
    let won = claim_notice(&store.lock(), user, day)
        .inspect_err(|err| tracing::warn!(%err, "doomsday: couldn't claim the spoiler notice"))
        .ok()?;
    if !won {
        return None;
    }
    let name = msg.member.as_ref().and_then(|m| m.nick.clone()).unwrap_or_else(|| msg.author.display_name().to_string());
    let squad = entry::member_badge(&store.lock(), user, squads_enabled()).ok().flatten();
    let person = art::Person { name, avatar: None, squad };
    let png = tokio::task::spawn_blocking(move || art::spoiler_notice(&person)).await.ok().flatten();
    if png.is_none() {
        return_notice(user, day);
    }
    png.map(|bytes| CreateAttachment::bytes(bytes, "spoiler-shield.png"))
}

async fn copy_file(source: &Attachment, filename: String) -> anyhow::Result<CreateAttachment> {
    let response = CDN
        .get(&source.url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?;
    let bytes = response.bytes().await.map_err(reqwest::Error::without_url)?;
    anyhow::ensure!(bytes.len() == source.size as usize, "Discord attachment download was incomplete");
    let mut file = CreateAttachment::bytes(bytes.to_vec(), filename);
    if let Some(description) = &source.description {
        file = file.description(description);
    }
    Ok(file)
}

fn attribution(author: u64) -> String {
    format!("<@{author}> said: ")
}

/// Wrap each line independently. Delimiters, code and escape sequences go
/// in a spoiler file, where the original Markdown cannot break the wrapper.
fn hidden_content(author: u64, original: &str) -> Option<String> {
    if original.contains(['|', '`', '\\']) {
        return None;
    }
    let mut body = attribution(author);
    for (index, line) in original.split('\n').enumerate() {
        if index != 0 {
            body.push('\n');
        }
        if line.trim().is_empty() {
            body.push_str(line);
        } else {
            body.push_str("||");
            body.push_str(line);
            body.push_str("||");
        }
    }
    (body.encode_utf16().count() <= MAX_CONTENT).then_some(body)
}

fn restore_content(author: u64, hidden: &str) -> Option<String> {
    let prefix = attribution(author);
    let body = hidden.strip_prefix(&prefix)?;
    if body == ATTACHED_TEXT {
        return Some(hidden.to_string());
    }
    let mut restored = prefix;
    for (index, line) in body.split('\n').enumerate() {
        if index != 0 {
            restored.push('\n');
        }
        if line.trim().is_empty() {
            restored.push_str(line);
        } else {
            restored.push_str(line.strip_prefix("||")?.strip_suffix("||")?);
        }
    }
    Some(restored)
}

async fn hide(ctx: &Context, msg: &Message, day: i64, can_attach: bool) -> anyhow::Result<bool> {
    let author = msg.author.id.get();
    let mut files = Vec::new();
    let body = match hidden_content(author, &msg.content) {
        Some(content) => content,
        None if can_attach && msg.attachments.len() < MAX_FILES => {
            files.push(CreateAttachment::bytes(msg.content.as_bytes().to_vec(), "SPOILER_message.txt"));
            format!("{}{ATTACHED_TEXT}", attribution(author))
        }
        // Do not remove a message that cannot be reposted intact.
        None => return Ok(false),
    };
    let file_bytes =
        msg.attachments.iter().map(|file| file.size as usize).sum::<usize>() + files.iter().map(|file| file.data.len()).sum::<usize>();
    if (!can_attach && !msg.attachments.is_empty()) || file_bytes >= MAX_UPLOAD_BYTES {
        return Ok(false);
    }
    for original in &msg.attachments {
        files.push(copy_file(original, format!("SPOILER_{}", original.filename)).await?);
    }
    let mut has_notice = false;
    if can_attach
        && files.len() < MAX_FILES
        && let Some(card) = notice(msg, day).await
    {
        if file_bytes + card.data.len() < MAX_UPLOAD_BYTES {
            files.push(card);
            has_notice = true;
        } else {
            return_notice(author, day);
        }
    }
    let button = CreateButton::new(format!("{PREFIX}{author}")).label("Not a spoiler").style(ButtonStyle::Secondary);
    let with_button = CreateMessage::new()
        .content(body)
        .allowed_mentions(CreateAllowedMentions::new())
        .flags(MessageFlags::SUPPRESS_EMBEDS)
        .components(vec![CreateActionRow::Buttons(vec![button, entry::event_button()])])
        .add_files(files);

    let repost = msg.channel_id.send_message(&ctx.http, with_button).await;
    let error = match repost {
        Ok(repost) => match msg.channel_id.delete_message(&ctx.http, msg.id).await {
            Ok(()) => {
                if let Some(store) = db()
                    && let Err(err) = store.lock().execute(
                        "INSERT OR IGNORE INTO dd_spoiler_hide (message_id,user_id) VALUES (?1,?2)",
                        (repost.id.get() as i64, author as i64),
                    )
                {
                    tracing::warn!(%err, "doomsday: couldn't record shielded message");
                }
                return Ok(true);
            }
            Err(err) => {
                if let Err(rollback) = repost.delete(&ctx.http).await {
                    tracing::warn!(%rollback, message_id = %repost.id, "doomsday: couldn't remove incomplete spoiler repost");
                }
                err
            }
        },
        Err(err) => err,
    };
    if has_notice {
        return_notice(author, day);
    }
    Err(error.into())
}

/// Every message in an allowed channel. Returns true when the Shield hid the
/// message (the caller then skips other handlers for it).
pub async fn on_message(ctx: &Context, msg: &Message) -> bool {
    let Some(guild) = msg.guild_id else {
        return false;
    };
    let now = Utc::now().timestamp();
    if msg.author.bot || msg.webhook_id.is_some() || !in_window(enabled(), shield_window(release_at(), spoiler_days()), now) {
        return false;
    }
    if super::event_guild(ctx) != Some(guild) {
        return false;
    }
    let subjects = control::var("VIZIER_DOOMSDAY_SPOILER_WORDS");
    let has_visible_files = msg.attachments.iter().any(|file| !file.filename.starts_with("SPOILER_"));
    if !looks_like_spoiler(&msg.content, subjects.as_deref().unwrap_or(DEFAULT_SUBJECTS), has_visible_files) {
        return false;
    }
    let Some(room) = outside_spoiler_rooms(ctx, guild, msg.channel_id).await else {
        return false;
    };
    let permissions = bot_permissions(ctx, guild, &room).await.unwrap_or_default();
    if !permissions.contains(Permissions::MANAGE_MESSAGES) {
        warn_permissions();
        return false;
    }
    match hide(ctx, msg, ist_day(now), permissions.contains(Permissions::ATTACH_FILES)).await {
        Ok(hidden) => hidden,
        Err(err) => {
            if err.downcast_ref::<serenity::Error>().is_some_and(missing_discord_permissions) {
                warn_permissions();
            } else {
                tracing::warn!(%err, message_id = %msg.id, "doomsday: couldn't shield a message");
            }
            false
        }
    }
}

fn may_restore(ctx: &Context, c: &ComponentInteraction, author: u64) -> bool {
    if c.user.id.get() == author || admin_ids().contains(&c.user.id.get()) {
        return true;
    }
    let (Some(guild_id), Some(member)) = (c.guild_id, c.member.as_ref()) else {
        return false;
    };
    member.permissions.is_some_and(|permissions| permissions.contains(Permissions::MANAGE_MESSAGES))
        || ctx.cache.guild(guild_id).is_some_and(|guild| guild.owner_id == c.user.id || house::has_mod_powers(&guild.roles, &member.roles))
}

async fn restore(ctx: &Context, c: &ComponentInteraction, author: u64) -> anyhow::Result<()> {
    let Some(content) = restore_content(author, &c.message.content) else {
        anyhow::bail!("shielded message markup is missing");
    };
    let mut attachments = EditAttachments::new();
    for source in &c.message.attachments {
        // The notice is the only file we added without a spoiler prefix.
        if let Some(filename) = source.filename.strip_prefix("SPOILER_") {
            attachments = attachments.add(copy_file(source, filename.to_string()).await?);
        }
    }
    let edit = EditMessage::new()
        .content(content)
        .components(vec![CreateActionRow::Buttons(vec![entry::event_button()])])
        .attachments(attachments)
        .suppress_embeds(false)
        .allowed_mentions(CreateAllowedMentions::new());
    c.channel_id.edit_message(&ctx.http, c.message.id, edit).await?;
    if let Some(store) = db()
        && let Err(err) = store.lock().execute("DELETE FROM dd_spoiler_hide WHERE message_id=?1", [c.message.id.get() as i64])
    {
        tracing::warn!(%err, "doomsday: couldn't clear restored message from Shield tally");
    }
    Ok(())
}

/// Buttons whose custom_id starts with `dd:spoiler:`. Returns true if handled.
pub async fn on_component(ctx: &Context, c: &ComponentInteraction) -> bool {
    let Some(id) = c.data.custom_id.strip_prefix(PREFIX) else {
        return false;
    };
    let author = id.parse::<u64>().ok().filter(|id| *id != 0);
    if let Some(author) =
        author.filter(|&author| c.guild_id.is_some() && c.message.author.id == ctx.cache.current_user().id && may_restore(ctx, c, author))
    {
        if c.defer_ephemeral(&ctx.http).await.is_ok() {
            let reply = match restore(ctx, c, author).await {
                Ok(()) => "Restored.",
                Err(err) => {
                    tracing::warn!(%err, message_id = %c.message.id, "doomsday: couldn't restore a message");
                    "Couldn't restore it. Try again?"
                }
            };
            let _ = c.edit_response(&ctx.http, EditInteractionResponse::new().content(reply)).await;
        }
    } else {
        let response = CreateInteractionResponseMessage::new().content("Only the author or a mod can restore this.").ephemeral(true);
        let _ = c.create_response(&ctx.http, CreateInteractionResponse::Message(response)).await;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doomsday_spoiler_detector_catches_visible_reveals() {
        for content in [
            "Avengers: DOOMSDAY ending ka twist",
            "DOOMSDAY post-credit reveal",
            "Doomsday post credits scene is wild",
            "Professor X returns bhai",
            "Thor’s death",
            "**LOKI** dies?!",
            "Peter Parker was killed.",
            "Doctor Doom kills someone",
            "Doom dies",
            "Bucky returns",
            "Spider-Man cameo!",
            "What a cameo from Yelena",
            "Tony Stark\ndies",
            "T'Challa returns!",
            "Spoiler: the surprise guest is back",
            "spoilers incoming, I saw it last night",
            "||Safe fakeout|| but Loki actually dies",
            "Loki ||some other context|| dies",
            "||Loki dies",
            r"\||Loki dies||",
            "`||Loki dies||`",
            "```txt\n||Loki dies||\n```",
        ] {
            assert!(looks_like_spoiler(content, DEFAULT_SUBJECTS, false), "{content}");
        }
    }

    #[test]
    fn doomsday_spoiler_detector_leaves_tags_and_chat_alone() {
        for content in [
            "",
            "Avengers: Doomsday ki tickets book kar li?",
            "Doomsday trailer dekh liya",
            "Thor looks great in the trailer!",
            "Peter Parker is my favourite",
            "The battery dies so fast yaar",
            "The twist was good",
            "Tax returns are due",
            "Doomsday is coming. What studies have you done?",
            "an unspoilered round",
            "Doomsday's end credits soundtrack is out",
            "stormtrooper dies",
            "Loki looks dashing",
            "A spoiler-free Doomsday review",
            "Where is the spoiler channel?",
            "Please use spoiler tags",
            "This is not a spoiler",
            "No spoilers please",
            "Without spoilers, did you like it?",
            "https://example.com/spoiler",
            "||Doomsday ending||",
            "Spoiler: ||Doom dies||",
            "Spoiler warning ahead! ||Thor dies||",
            "Spoiler: ||Doom dies|| okay bye",
            "Doomsday: ||the post-credit cameo||",
            "||spoiler: Loki dies|| catch you later",
            "||Loki dies|| ||Thor returns||",
            "||Loki|| dies",
            "Doomsday ||secret ending|| tickets",
        ] {
            assert!(!looks_like_spoiler(content, DEFAULT_SUBJECTS, false), "{content}");
        }
        assert!(looks_like_spoiler("Spoiler: ||from the film||", DEFAULT_SUBJECTS, true));
    }

    #[test]
    fn doomsday_configured_spoiler_subjects_and_rooms() {
        let subjects = "  Major Planet, , Silver-Lynx\nEarth 42";
        assert!(looks_like_spoiler("Silver Lynx dies", subjects, false));
        assert!(looks_like_spoiler("EARTH-42 post credits", subjects, false));
        assert!(!looks_like_spoiler("A minor planet dies", subjects, false));
        assert!(!looks_like_spoiler("Loki returns", subjects, false));
        assert!(looks_like_spoiler("Spoiler: Loki returns", subjects, false));

        assert!(allowed_room(10, "the-avengers", Some(10)));
        assert!(allowed_room(11, "Doomsday-SPOILERS", Some(10)));
        assert!(!allowed_room(11, "the-avengers", Some(10)));
    }

    #[test]
    fn doomsday_shield_and_marvel_week_switch_at_the_boundaries() {
        let shield = shield_window(10, 7);
        assert!(!in_window(true, shield, 9));
        assert!(in_window(true, shield, 10));
        assert!(in_window(true, shield, 10 + 7 * 86_400 - 1));
        assert!(!in_window(true, shield, 10 + 7 * 86_400));
        assert!(!in_window(true, shield_window(10, 0), 10));
        assert!(!in_window(false, shield, 10));
        assert!(!marvel_roll(true, (10, 20), 9, 0));
        assert!(marvel_roll(true, (10, 20), 10, 59));
        assert!(!marvel_roll(true, (10, 20), 10, 60));
        assert!(marvel_roll(true, (10, 20), 19, 0));
        assert!(!marvel_roll(true, (10, 20), 20, 0));
        assert!(!marvel_roll(false, (10, 20), 10, 0));
        assert_eq!((0..100).filter(|&roll| marvel_roll(true, (10, 20), 15, roll)).count(), 60);
    }

    #[test]
    fn doomsday_notice_is_once_per_person_per_ist_day() {
        let conn = super::super::memory();
        let midnight = crate::channels::discord::month::parse_ist("2026-12-19 00:00").unwrap();
        let day = ist_day(midnight - 1);
        assert_eq!(ist_day(midnight), day + 1);
        assert!(claim_notice(&conn, 7, day).unwrap());
        assert!(!claim_notice(&conn, 7, day).unwrap());
        assert!(claim_notice(&conn, 8, day).unwrap());
        assert!(claim_notice(&conn, 7, day + 1).unwrap());
        release_notice(&conn, 7, day).unwrap();
        assert!(claim_notice(&conn, 7, day).unwrap());
        assert!(!claim_notice(&conn, 8, day).unwrap());
    }

    #[test]
    fn doomsday_spoiler_wrapping_and_restoring_preserve_text_and_links() {
        let original = "Doomsday ending ka twist\n\nhttps://example.com/photo.png #ha\n";
        let hidden = hidden_content(123, original).unwrap();
        assert_eq!(hidden, "<@123> said: ||Doomsday ending ka twist||\n\n||https://example.com/photo.png #ha||\n");
        assert_eq!(restore_content(123, &hidden).unwrap(), format!("<@123> said: {original}"));
        assert!(restore_content(7, &hidden).is_none());
        assert!(restore_content(123, "<@123> said: Already restored").is_none());
        assert_eq!(restore_content(123, "<@123> said: (message attached)").unwrap(), "<@123> said: (message attached)");
        assert!(hidden_content(123, "||tagged|| Loki dies").is_none());
        assert!(hidden_content(123, "Loki dies with `code`").is_none());
        assert!(hidden_content(123, "Loki dies \\").is_none());
        assert!(hidden_content(123, &"🦹".repeat(1000)).is_none());
        assert!(format!("{PREFIX}{}", u64::MAX).len() <= 100);
    }
}
