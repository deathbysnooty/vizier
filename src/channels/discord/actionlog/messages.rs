//! Message notices use the same archive and audit lookup as the panel.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serenity::all::{
    ButtonStyle, ChannelId, ComponentInteraction, Context, CreateActionRow, CreateAttachment,
    CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseMessage, GetMessages, GuildId, Message, MessageId, MessageUpdateEvent,
    Timestamp,
};
use tokio::sync::Semaphore;

use super::super::msglog::{self, DeleteCopy, DeleteReceipt, EditReceipt};
use super::{BLUE, Kind, Post, destination, ignores, submit};

const COPY_USER: &str = "actionlog:uid:";
const UNKNOWN: &str = "(not known — sent before the bot was watching)";
const CUT: &str = "… (cut, full text on the panel)";
const FIELD_LIMIT: usize = 1024;
const DELETE_RED: u32 = 0xe74c3c;
const ARCHIVE_WAIT: Duration = Duration::from_secs(10);
const REST_WAIT: Duration = Duration::from_secs(5);

// Bursts share the archive's audit read. Only a few preparation jobs can do a
// context lookup, read images, or compute a diff at the same time.
static PREPARING: Semaphore = Semaphore::const_new(4);

pub(in super::super) fn owns_component(id: &str) -> bool {
    id.starts_with(COPY_USER)
}

pub(in super::super) async fn on_component(ctx: &Context, component: &ComponentInteraction) {
    let Some(user) = component
        .data
        .custom_id
        .strip_prefix(COPY_USER)
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|id| *id > 0)
    else {
        return;
    };
    let reply = CreateInteractionResponseMessage::new()
        .ephemeral(true)
        .content(format!("```\n{user}\n```"));
    if let Err(error) = component
        .create_response(&ctx.http, CreateInteractionResponse::Message(reply))
        .await
    {
        tracing::debug!(%error, "action log could not answer Get User ID");
    }
}

fn message_destination(
    ctx: &Context,
    kind: Kind,
    guild: GuildId,
    source: ChannelId,
) -> Option<ChannelId> {
    let channel = destination(kind, Some(source))?;
    let place = msglog::place(ctx, guild, source)?;
    (!place
        .parent_id
        .is_some_and(|parent| ignores(ChannelId::new(parent))))
    .then_some(channel)
}

pub(in super::super) fn edit_destination(
    ctx: &Context,
    event: &MessageUpdateEvent,
) -> Option<ChannelId> {
    event.content.as_ref()?;
    if event.author.as_ref().is_some_and(|user| user.bot) || event.webhook_id.flatten().is_some() {
        return None;
    }
    message_destination(ctx, Kind::MessageEdited, event.guild_id?, event.channel_id)
}

pub(in super::super) fn delete_destination(
    ctx: &Context,
    source: ChannelId,
    guild: Option<GuildId>,
    bulk: bool,
) -> Option<ChannelId> {
    let kind = if bulk {
        Kind::MessagesPurged
    } else {
        Kind::MessageDeleted
    };
    message_destination(ctx, kind, guild?, source)
}

pub(in super::super) fn on_message_edit(
    ctx: &Context,
    old: Option<Message>,
    new: Option<Message>,
    event: MessageUpdateEvent,
    log_channel: ChannelId,
    archived: Option<EditReceipt>,
) {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let (Some(guild), Some(after)) = (event.guild_id, event.content) else {
            return;
        };
        let cached = old.as_ref().or(new.as_ref());
        if cached.is_some_and(|msg| msg.author.bot || msg.webhook_id.is_some()) {
            return;
        }
        let archived = match (old.is_none(), archived) {
            (true, Some(receipt)) => tokio::time::timeout(ARCHIVE_WAIT, receipt)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten(),
            _ => None,
        };
        let before = old
            .as_ref()
            .map(|msg| msg.content.as_str())
            .or(archived.as_ref().map(|copy| copy.content.as_str()));
        if before == Some(after.as_str()) || (before.is_none() && event.edited_timestamp.is_none())
        {
            return;
        }
        let Ok(_permit) = PREPARING.acquire().await else {
            return;
        };
        let mut author = event
            .author
            .as_ref()
            .or_else(|| cached.map(|msg| &msg.author))
            .map(|user| user.id.get());
        author = author.or_else(|| archived.as_ref().map(|copy| copy.author_id));
        if author.is_none()
            && let Ok(Ok(message)) =
                tokio::time::timeout(REST_WAIT, event.channel_id.message(&ctx.http, event.id)).await
        {
            if message.author.bot || message.webhook_id.is_some() {
                return;
            }
            author = Some(message.author.id.get());
        }
        let before = before.map(str::to_owned);
        let source = event.channel_id;
        let id = event.id;
        let when = event.edited_timestamp.unwrap_or_else(Timestamp::now);
        let Ok(embed) = tokio::task::spawn_blocking(move || {
            edit_embed(source, id, author, before.as_deref(), &after, when)
        })
        .await
        else {
            return;
        };
        let buttons = message_buttons(author, "Jump to Message", jump_url(guild, source, Some(id)));
        submit(
            &ctx,
            guild,
            log_channel,
            Post::with_extras(embed, Vec::new(), buttons),
        );
    });
}

pub(in super::super) fn on_message_delete(
    ctx: &Context,
    source: ChannelId,
    ids: Vec<MessageId>,
    guild: GuildId,
    bulk: bool,
    log_channel: ChannelId,
    archived: Option<DeleteReceipt>,
) {
    let Some(&id) = ids.first() else { return };
    let ctx = ctx.clone();
    let when = Timestamp::now();
    tokio::spawn(async move {
        let completed = match archived {
            Some(receipt) => matches!(
                tokio::time::timeout(ARCHIVE_WAIT, receipt).await,
                Ok(Ok(()))
            ),
            None => false,
        };
        let Ok(_permit) = PREPARING.acquire().await else {
            return;
        };
        let post = if bulk {
            let Ok(post) =
                tokio::task::spawn_blocking(move || purge_post(source, &ids, when)).await
            else {
                return;
            };
            post
        } else {
            let cached = ctx.cache.message(source, id).map(|msg| (*msg).clone());
            if cached
                .as_ref()
                .is_some_and(|msg| msg.author.bot || msg.webhook_id.is_some())
            {
                return;
            }
            let Ok(Some((embed, author, pictures))) = tokio::task::spawn_blocking(move || {
                prepare_deletion(source, id, when, completed, cached.as_ref())
            })
            .await
            else {
                return;
            };
            // Discord can see the nearest surviving message, including bots and
            // messages from before the archive was started.
            let previous = tokio::time::timeout(
                REST_WAIT,
                source.messages(&ctx.http, GetMessages::new().before(id).limit(1)),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|messages| messages.first().map(|msg| msg.id));
            let buttons =
                message_buttons(author, "Jump to Context", jump_url(guild, source, previous));
            Post::with_saved_pictures(embed, pictures, buttons)
        };
        submit(&ctx, guild, log_channel, post);
    });
}

fn prepare_deletion(
    source: ChannelId,
    id: MessageId,
    when: Timestamp,
    completed: bool,
    cached: Option<&Message>,
) -> Option<(CreateEmbed, Option<u64>, SavedPictures)> {
    let reader = msglog::reader();
    let archive =
        reader.and_then(|reader| msglog::deleted_copy(&reader.conn.lock(), id.get()).ok());
    if completed && matches!(archive, Some(None)) {
        // The writer deliberately has no deletion row for a bot or webhook.
        return None;
    }
    let copy = archive.flatten();
    let author = copy
        .as_ref()
        .and_then(|copy| copy.author_id)
        .or_else(|| cached.map(|msg| msg.author.id.get()));
    let content = copy
        .as_ref()
        .and_then(|copy| copy.content.as_deref())
        .or_else(|| cached.map(|msg| msg.content.as_str()));
    let when = copy
        .as_ref()
        .and_then(|copy| Timestamp::from_millis(copy.deleted_ms).ok())
        .unwrap_or(when);
    let deleter = copy.as_ref().and_then(|copy| copy.deleter_id);
    let embed = delete_embed(source, id, author, content, deleter, when);
    Some((embed, author, SavedPictures(id)))
}

/// Leave bytes on disk until the sender gets to this notice, so a burst of
/// deletions cannot fill the queue with images. A download that finished after
/// we prepared the notice can still be attached.
pub(super) struct SavedPictures(MessageId);

impl SavedPictures {
    pub(super) fn load(self) -> Vec<CreateAttachment> {
        let Some(reader) = msglog::reader() else {
            return Vec::new();
        };
        let files = msglog::deleted_copy(&reader.conn.lock(), self.0.get())
            .ok()
            .flatten()
            .map_or_else(Vec::new, |copy| copy.files);
        Self::load_files(&reader.root, files)
    }

    fn load_files(root: &Path, files: Vec<msglog::StoredFile>) -> Vec<CreateAttachment> {
        files
            .into_iter()
            .filter_map(|file| {
                let (bytes, kind) = msglog::read_deleted_picture(root, &file)?;
                let extension = kind.strip_prefix("image/")?;
                let name = format!("deleted-{}.{}", file.n + 1, extension);
                Some(CreateAttachment::bytes(bytes, name))
            })
            .collect()
    }
}

fn purge_post(source: ChannelId, ids: &[MessageId], when: Timestamp) -> Post {
    let mut copies = HashMap::new();
    if let Some(reader) = msglog::reader() {
        let conn = reader.conn.lock();
        for id in ids {
            if let Ok(Some(copy)) = msglog::deleted_copy(&conn, id.get()) {
                copies.insert(*id, copy);
            }
        }
    }
    let deleted_by = copies.values().find_map(|copy| copy.deleter_id);
    let transcript = purge_transcript(ids, &copies);
    let attachment = CreateAttachment::bytes(transcript, "messages-purged.txt");
    Post::with_extras(
        purge_embed(source, ids.len(), deleted_by, when),
        vec![attachment],
        Vec::new(),
    )
}

fn purge_transcript(ids: &[MessageId], copies: &HashMap<MessageId, DeleteCopy>) -> String {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    let mut output = String::new();
    for id in ids {
        let copy = copies.get(&id);
        let time = DateTime::<Utc>::from_timestamp_millis(msglog::snowflake_ms(id.get()))
            .unwrap_or_default();
        let author = copy
            .and_then(|copy| copy.author_name.as_ref().zip(copy.author_id))
            .map_or_else(
                || "Unknown author".to_string(),
                |(name, id)| format!("{name} ({id})"),
            );
        let content = copy
            .and_then(|copy| copy.content.as_deref())
            .unwrap_or(UNKNOWN);
        output.push_str(&format!(
            "[{time}] {author} | Message ID: {id}\n{content}\n\n"
        ));
    }
    output
}

fn jump_url(guild: GuildId, source: ChannelId, message: Option<MessageId>) -> String {
    let mut url = format!("https://discord.com/channels/{guild}/{source}");
    if let Some(message) = message {
        url.push_str(&format!("/{message}"));
    }
    url
}

fn message_buttons(author: Option<u64>, jump_label: &str, jump: String) -> Vec<CreateActionRow> {
    vec![CreateActionRow::Buttons(vec![
        CreateButton::new(format!("{COPY_USER}{}", author.unwrap_or_default()))
            .label("Get User ID")
            .style(ButtonStyle::Secondary)
            .disabled(author.is_none()),
        CreateButton::new_link(jump).label(jump_label),
    ])]
}

fn from_line(author: Option<u64>, channel: ChannelId) -> String {
    let who = author.map_or_else(|| "Unknown member".to_string(), |id| format!("<@{id}>"));
    format!("From: {who}    In: <#{channel}>")
}

fn message_footer(author: Option<u64>, message: MessageId) -> CreateEmbedFooter {
    let id = author.map_or_else(|| "unknown".to_string(), |id| id.to_string());
    CreateEmbedFooter::new(format!("Author: {id} | Message ID: {message}"))
}

fn edit_embed(
    source: ChannelId,
    id: MessageId,
    author: Option<u64>,
    before: Option<&str>,
    after: &str,
    when: Timestamp,
) -> CreateEmbed {
    let (before, after) = match before {
        Some(before) => diff_fields(before, after),
        None => (UNKNOWN.into(), plain_field(after)),
    };
    CreateEmbed::new()
        .title("Message Edited")
        .colour(BLUE)
        .description(from_line(author, source))
        .field("Before", before, false)
        .field("After", after, false)
        .footer(message_footer(author, id))
        .timestamp(when)
}

fn delete_embed(
    source: ChannelId,
    id: MessageId,
    author: Option<u64>,
    content: Option<&str>,
    deleter: Option<u64>,
    when: Timestamp,
) -> CreateEmbed {
    let mut line = from_line(author, source);
    if let Some(deleter) = deleter {
        line.push_str(&format!("\nDeleted by <@{deleter}>"));
    }
    CreateEmbed::new()
        .title("Message Deleted")
        .colour(DELETE_RED)
        .description(line)
        .field(
            "Content",
            content.map_or_else(|| UNKNOWN.into(), plain_field),
            false,
        )
        .footer(message_footer(author, id))
        .timestamp(when)
}

fn purge_embed(
    source: ChannelId,
    count: usize,
    deleter: Option<u64>,
    when: Timestamp,
) -> CreateEmbed {
    let mut line = format!("{count} messages deleted in <#{source}>");
    if let Some(deleter) = deleter {
        line.push_str(&format!("\nDeleted by <@{deleter}>"));
    }
    CreateEmbed::new()
        .title("Messages Purged")
        .colour(DELETE_RED)
        .description(line)
        .timestamp(when)
}

fn plain_field(text: &str) -> String {
    field_text(&[(text, "")])
}

fn diff_fields(before: &str, after: &str) -> (String, String) {
    let a: Vec<&str> = before.split_whitespace().collect();
    let b: Vec<&str> = after.split_whitespace().collect();
    let cols = b.len() + 1;
    // Keep the longest common subsequence of words and mark everything else.
    // u16 fits more than a Discord message's worth of words.
    let mut common = vec![0u16; (a.len() + 1) * cols];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i * cols + j] = if a[i] == b[j] {
                1 + common[(i + 1) * cols + j + 1]
            } else {
                common[(i + 1) * cols + j].max(common[i * cols + j + 1])
            };
        }
    }
    let mut removed = vec![true; a.len()];
    let mut added = vec![true; b.len()];
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            removed[i] = false;
            added[j] = false;
            i += 1;
            j += 1;
        } else if common[(i + 1) * cols + j] >= common[i * cols + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    (
        marked_words(before, &a, &removed, "~~"),
        marked_words(after, &b, &added, "__"),
    )
}

fn marked_words(text: &str, words: &[&str], changed: &[bool], marker: &str) -> String {
    let mut parts = Vec::new();
    let mut end = 0;
    for (word, changed) in words.iter().zip(changed) {
        let start = end + text[end..].len() - text[end..].trim_start().len();
        parts.push((&text[end..start], ""));
        parts.push((*word, if *changed { marker } else { "" }));
        end = start + word.len();
    }
    parts.push((&text[end..], ""));
    field_text(&parts)
}

fn markdown(character: char) -> bool {
    matches!(
        character,
        '\\' | '*'
            | '_'
            | '~'
            | '`'
            | '|'
            | '['
            | ']'
            | '('
            | ')'
            | '<'
            | '>'
            | '#'
            | '-'
            | '+'
            | '.'
            | '!'
    )
}

fn field_text(parts: &[(&str, &str)]) -> String {
    let total: usize = parts
        .iter()
        .map(|(text, marker)| {
            text.chars()
                .map(|c| c.len_utf16() + usize::from(markdown(c)))
                .sum::<usize>()
                + 2 * marker.len()
        })
        .sum();
    let mut remaining = if total > FIELD_LIMIT {
        FIELD_LIMIT - CUT.encode_utf16().count()
    } else {
        FIELD_LIMIT
    };
    let mut output = String::new();
    for &(text, marker) in parts {
        if remaining <= 2 * marker.len() {
            break;
        }
        let start = output.len();
        let available = remaining - 2 * marker.len();
        let mut used = 0;
        output.push_str(marker);
        let mut complete = true;
        for c in text.chars() {
            let width = c.len_utf16() + usize::from(markdown(c));
            if used + width > available {
                complete = false;
                break;
            }
            if markdown(c) {
                output.push('\\');
            }
            output.push(c);
            used += width;
        }
        if used == 0 {
            output.truncate(start);
        } else {
            output.push_str(marker);
            remaining -= used + 2 * marker.len();
        }
        if !complete {
            break;
        }
    }
    if total > FIELD_LIMIT {
        output.push_str(CUT);
    }
    if output.trim().is_empty() {
        "(empty)".into()
    } else {
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn when() -> Timestamp {
        Timestamp::from_millis(1_790_000_000_000).unwrap()
    }

    fn json(embed: CreateEmbed) -> Value {
        serde_json::to_value(embed).unwrap()
    }

    #[test]
    fn word_diff_marks_only_changes_and_keeps_whitespace() {
        assert_eq!(
            diff_fields("a   red fox\njumps", "a   blue fox\njumps now"),
            (
                "a   ~~red~~ fox\njumps".into(),
                "a   __blue__ fox\njumps __now__".into()
            )
        );
        assert_eq!(
            diff_fields("a fox fox runs", "a fox runs"),
            ("a fox ~~fox~~ runs".into(), "a fox runs".into())
        );
    }

    #[test]
    fn member_markdown_is_escaped_before_diff_markup() {
        assert_eq!(
            diff_fields("say **old**", "say __new__"),
            (r"say ~~\*\*old\*\*~~".into(), r"say __\_\_new\_\___".into())
        );
        assert_eq!(plain_field("<@99> `code`"), r"\<@99\> \`code\`");
    }

    #[test]
    fn long_fields_fit_and_keep_markers_closed() {
        let long = "😀_".repeat(400);
        let (before, after) = diff_fields(&long, "short");
        assert!(before.encode_utf16().count() <= FIELD_LIMIT);
        assert!(before.starts_with("~~😀\\_"));
        assert!(before.ends_with(&format!("~~{CUT}")));
        assert_eq!(after, "__short__");
        assert!(plain_field(&long).encode_utf16().count() <= FIELD_LIMIT);
    }

    #[test]
    fn edit_layout_includes_unknown_before_and_jump_buttons() {
        let (source, message, guild) = (ChannelId::new(10), MessageId::new(20), GuildId::new(30));
        let embed = json(edit_embed(source, message, Some(40), None, "hi", when()));
        assert_eq!(embed["title"], "Message Edited");
        assert_eq!(embed["description"], "From: <@40>    In: <#10>");
        assert_eq!(embed["color"], BLUE);
        assert_eq!(embed["fields"][0]["name"], "Before");
        assert_eq!(embed["fields"][0]["value"], UNKNOWN);
        assert_eq!(embed["fields"][1]["name"], "After");
        assert_eq!(embed["fields"][1]["value"], "hi");
        assert_eq!(embed["footer"]["text"], "Author: 40 | Message ID: 20");
        assert!(embed["timestamp"].is_string());

        let components = serde_json::to_value(message_buttons(
            Some(40),
            "Jump to Message",
            jump_url(guild, source, Some(message)),
        ))
        .unwrap();
        let buttons = &components[0]["components"];
        assert_eq!(buttons[0]["label"], "Get User ID");
        assert_eq!(buttons[0]["custom_id"], "actionlog:uid:40");
        assert!(owns_component(buttons[0]["custom_id"].as_str().unwrap()));
        assert_eq!(buttons[1]["label"], "Jump to Message");
        assert_eq!(buttons[1]["url"], "https://discord.com/channels/30/10/20");
    }

    #[test]
    fn delete_layout_has_audit_author_and_channel_context_fallback() {
        let (source, message, guild) = (ChannelId::new(10), MessageId::new(20), GuildId::new(30));
        let embed = json(delete_embed(
            source,
            message,
            Some(40),
            Some("said this"),
            Some(50),
            when(),
        ));
        assert_eq!(embed["title"], "Message Deleted");
        assert_eq!(
            embed["description"],
            "From: <@40>    In: <#10>\nDeleted by <@50>"
        );
        assert_eq!(embed["color"], DELETE_RED);
        assert_eq!(embed["fields"][0]["name"], "Content");
        assert_eq!(embed["fields"][0]["value"], "said this");

        let components = serde_json::to_value(message_buttons(
            None,
            "Jump to Context",
            jump_url(guild, source, None),
        ))
        .unwrap();
        let buttons = &components[0]["components"];
        assert_eq!(buttons[0]["disabled"], true);
        assert_eq!(buttons[1]["label"], "Jump to Context");
        assert_eq!(buttons[1]["url"], "https://discord.com/channels/30/10");
    }

    #[test]
    fn deferred_pictures_use_the_saved_bytes_and_skip_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("deleted")).unwrap();
        std::fs::write(dir.path().join("deleted/20_0.png"), b"saved copy").unwrap();
        let files = vec![
            msglog::StoredFile {
                n: 0,
                path: "deleted/20_0.png".into(),
                bytes: 10,
                name: "original.png".into(),
            },
            msglog::StoredFile {
                n: 1,
                path: "deleted/20_1.png".into(),
                bytes: 10,
                name: "missing.png".into(),
            },
        ];
        let attachments = SavedPictures::load_files(dir.path(), files);
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].data.as_slice(), b"saved copy");
        assert_eq!(attachments[0].filename, "deleted-1.png");
    }

    #[test]
    fn purge_transcript_orders_original_timestamps_and_includes_uncopied_messages() {
        let (a, b) = (MessageId::new(1), MessageId::new(4_194_304_002));
        let copies = HashMap::from([(
            b,
            DeleteCopy {
                author_id: Some(30),
                author_name: Some("Lodu".into()),
                content: Some("hi\nagain".into()),
                deleted_ms: 1_790_000_000_000,
                files: Vec::new(),
                deleter_id: Some(40),
            },
        )]);
        let transcript = purge_transcript(&[b, a], &copies);
        assert_eq!(
            transcript,
            format!(
                "[2015-01-01 00:00:00 UTC] Unknown author | Message ID: 1\n{UNKNOWN}\n\n[2015-01-01 00:00:01 UTC] Lodu (30) | Message ID: 4194304002\nhi\nagain\n\n"
            )
        );
        let embed = json(purge_embed(ChannelId::new(20), 2, Some(40), when()));
        assert_eq!(embed["title"], "Messages Purged");
        assert_eq!(
            embed["description"],
            "2 messages deleted in <#20>\nDeleted by <@40>"
        );
    }
}
