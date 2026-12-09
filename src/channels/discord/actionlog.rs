//! Discord gateway events posted to the server's action log.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serenity::all::{
    Cache, Channel, ChannelId, Context, CreateActionRow, CreateAllowedMentions, CreateAttachment,
    CreateEmbed, CreateMessage, GuildId, Http, UserId,
};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout_at};

use super::control;

pub(super) mod members;
pub(super) mod messages;
pub(super) mod misc;

pub(super) const GREEN: u32 = 0x57f287;
pub(super) const BLUE: u32 = 0x3498db;
pub(super) const RED: u32 = 0xed4245;

pub(super) const ENABLED: &str = "VIZIER_ACTIONLOG";
pub(super) const IGNORE_CHANNELS: &str = "VIZIER_ACTIONLOG_IGNORE_CHANNELS";

#[derive(Clone, Copy)]
pub(super) enum Route {
    Main,
    Messages,
    Members,
    Channels,
    Misc,
}

impl Route {
    pub(super) const ALL: [Self; 5] = [
        Self::Main,
        Self::Messages,
        Self::Members,
        Self::Channels,
        Self::Misc,
    ];

    pub(super) fn setting(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Main => (
                "VIZIER_ACTIONLOG_CHANNEL",
                "Main log channel",
                "Receives events without a specific channel of their own.",
                "",
            ),
            Self::Messages => (
                "VIZIER_ACTIONLOG_MESSAGES_CHANNEL",
                "Message log channel",
                "Receives edits, deletions and purges.",
                "1516778587204620390",
            ),
            Self::Members => (
                "VIZIER_ACTIONLOG_MEMBERS_CHANNEL",
                "Member log channel",
                "Receives joins, leaves and member updates.",
                "1516778759162957904",
            ),
            Self::Channels => (
                "VIZIER_ACTIONLOG_CHANNELS_CHANNEL",
                "Channel log channel",
                "Receives voice moves and channel changes.",
                "1516778907276415036",
            ),
            Self::Misc => (
                "VIZIER_ACTIONLOG_MISC_CHANNEL",
                "Misc log channel",
                "Receives emoji, sticker, role and server changes.",
                "1516505208715214928",
            ),
        }
    }

    fn channel(self) -> Option<u64> {
        let (key, _, _, default) = self.setting();
        match control::var(key) {
            Some(value) => value.parse::<u64>().ok().filter(|id| *id != 0),
            None if control::origin(key) == control::Origin::Panel => None,
            None => default.parse().ok(),
        }
    }
}

macro_rules! event_kinds {
    ($($kind:ident => ($key:literal, $label:literal, $route:ident)),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(super) enum Kind { $($kind),+ }

        impl Kind {
            pub(super) const ALL: &[Self] = &[$(Self::$kind),+];

            pub(super) fn setting(self) -> (&'static str, &'static str) {
                match self {
                    $(Self::$kind => (concat!("VIZIER_ACTIONLOG_", $key), $label)),+
                }
            }

            fn route(self) -> Route {
                match self {
                    $(Self::$kind => Route::$route),+
                }
            }
        }
    };
}

event_kinds! {
    MessageDeleted => ("MESSAGE_DELETED", "Message deleted", Messages),
    MessageEdited => ("MESSAGE_EDITED", "Message edited", Messages),
    MessagesPurged => ("MESSAGES_PURGED", "Messages purged", Messages),
    MemberJoined => ("MEMBER_JOINED", "Member joined", Members),
    MemberLeft => ("MEMBER_LEFT", "Member left", Members),
    MemberBanned => ("MEMBER_BANNED", "Member banned", Members),
    MemberUnbanned => ("MEMBER_UNBANNED", "Member unbanned", Members),
    MemberTimedOut => ("MEMBER_TIMED_OUT", "Member timed out", Members),
    MemberTimeoutRemoved => ("MEMBER_TIMEOUT_REMOVED", "Member timeout removed", Members),
    MemberRolesAdded => ("MEMBER_ROLES_ADDED", "Member roles added", Members),
    MemberRolesRemoved => ("MEMBER_ROLES_REMOVED", "Member roles removed", Members),
    MemberNicknameChanged => ("MEMBER_NICKNAME_CHANGED", "Nickname changed", Members),
    MemberUsernameChanged => ("MEMBER_USERNAME_CHANGED", "Username changed", Members),
    MemberAvatarChanged => ("MEMBER_AVATAR_CHANGED", "Avatar changed", Members),
    VoiceJoined => ("VOICE_JOINED", "Voice joined", Channels),
    VoiceLeft => ("VOICE_LEFT", "Voice left", Channels),
    VoiceMoved => ("VOICE_MOVED", "Voice moved", Channels),
    ChannelCreated => ("CHANNEL_CREATED", "Channel created", Channels),
    ChannelDeleted => ("CHANNEL_DELETED", "Channel deleted", Channels),
    ChannelUpdated => ("CHANNEL_UPDATED", "Channel updated", Channels),
    RoleCreated => ("ROLE_CREATED", "Role created", Misc),
    RoleDeleted => ("ROLE_DELETED", "Role deleted", Misc),
    RoleUpdated => ("ROLE_UPDATED", "Role updated", Misc),
    InviteCreated => ("INVITE_CREATED", "Invite created", Misc),
    InviteDeleted => ("INVITE_DELETED", "Invite deleted", Misc),
    EmojiCreated => ("EMOJI_CREATED", "Emoji created", Misc),
    EmojiDeleted => ("EMOJI_DELETED", "Emoji deleted", Misc),
    EmojiUpdated => ("EMOJI_UPDATED", "Emoji updated", Misc),
    StickerCreated => ("STICKER_CREATED", "Sticker created", Misc),
    StickerDeleted => ("STICKER_DELETED", "Sticker deleted", Misc),
    StickerUpdated => ("STICKER_UPDATED", "Sticker updated", Misc),
    GuildUpdated => ("GUILD_UPDATED", "Server updated", Misc),
}

pub(super) fn enabled() -> bool {
    control::on(ENABLED, false)
}

pub(super) fn ignores(channel: ChannelId) -> bool {
    let id = channel.get();
    control::ids(IGNORE_CHANNELS).contains(&id)
        || Route::ALL.iter().any(|route| route.channel() == Some(id))
}

pub(super) fn destination(kind: Kind, source: Option<ChannelId>) -> Option<ChannelId> {
    if !enabled() || !control::on(kind.setting().0, true) || source.is_some_and(ignores) {
        return None;
    }
    kind.route()
        .channel()
        .or_else(|| Route::Main.channel())
        .map(ChannelId::new)
}

pub(super) struct Post {
    embed: CreateEmbed,
    extras: Option<Extras>,
}

struct Extras {
    attachments: Attachments,
    components: Vec<CreateActionRow>,
}

enum Attachments {
    Ready(Vec<CreateAttachment>),
    Saved(messages::SavedPictures),
}

impl Post {
    pub(super) fn embed(embed: CreateEmbed) -> Self {
        Self {
            embed,
            extras: None,
        }
    }

    pub(super) fn with_extras(
        embed: CreateEmbed,
        attachments: Vec<CreateAttachment>,
        components: Vec<CreateActionRow>,
    ) -> Self {
        Self {
            embed,
            extras: Some(Extras {
                attachments: Attachments::Ready(attachments),
                components,
            }),
        }
    }

    fn with_saved_pictures(
        embed: CreateEmbed,
        pictures: messages::SavedPictures,
        components: Vec<CreateActionRow>,
    ) -> Self {
        Self {
            embed,
            extras: Some(Extras {
                attachments: Attachments::Saved(pictures),
                components,
            }),
        }
    }
}

const QUEUE_CAPACITY: usize = 1024;
const BATCH_WINDOW: Duration = Duration::from_millis(650);
const POST_INTERVAL: Duration = Duration::from_millis(250);
const MAX_EMBEDS: usize = 10;
const MAX_EMBED_TEXT: usize = 6000;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Target {
    guild: GuildId,
    channel: ChannelId,
    bot: UserId,
}

struct Delivery {
    target: Target,
    cache: Arc<Cache>,
    http: Arc<Http>,
    post: Post,
}

static QUEUE: OnceLock<mpsc::Sender<Delivery>> = OnceLock::new();

pub(super) fn submit(ctx: &Context, guild: GuildId, channel: ChannelId, post: Post) {
    let queue = QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        tokio::spawn(deliver(receiver));
        sender
    });
    let delivery = Delivery {
        target: Target {
            guild,
            channel,
            bot: ctx.cache.current_user().id,
        },
        cache: ctx.cache.clone(),
        http: ctx.http.clone(),
        post,
    };
    if queue.try_send(delivery).is_err() {
        tracing::warn!(%guild, %channel, "action log queue unavailable");
    }
}

async fn deliver(mut receiver: mpsc::Receiver<Delivery>) {
    while let Some(first) = receiver.recv().await {
        let mut groups = HashMap::<_, (_, _, Vec<_>)>::new();
        let deadline = Instant::now() + BATCH_WINDOW;
        let mut next = first;
        for count in 1..=QUEUE_CAPACITY {
            let (_, _, posts) = groups
                .entry(next.target)
                .or_insert_with(|| (next.cache, next.http, Vec::new()));
            posts.push(next.post);
            if count == QUEUE_CAPACITY {
                break;
            }
            match timeout_at(deadline, receiver.recv()).await {
                Ok(Some(delivery)) => next = delivery,
                _ => break,
            }
        }
        for (target, (cache, http, posts)) in groups {
            if !enabled() || !belongs_to_guild(target, &cache, &http).await {
                continue;
            }
            for batch in batches(posts) {
                if !enabled() {
                    break;
                }
                let post = batch.into_message().await;
                if let Err(err) = target.channel.send_message(&http, post).await {
                    tracing::warn!(channel = %target.channel, %err, "action log post failed");
                }
                sleep(POST_INTERVAL).await;
            }
        }
    }
}

async fn belongs_to_guild(target: Target, cache: &Cache, http: &Http) -> bool {
    // The configured IDs can be shared between clients. Keep every event in
    // its own server, including when the defaults belong to another server.
    if let Some(guild) = cache.guild(target.guild) {
        return guild.channels.contains_key(&target.channel)
            || guild
                .threads
                .iter()
                .any(|thread| thread.id == target.channel);
    }
    matches!(
        target.channel.to_channel(http).await,
        Ok(Channel::Guild(channel)) if channel.guild_id == target.guild
    )
}

fn embed_text_len(embed: &CreateEmbed) -> usize {
    let Ok(value) = serde_json::to_value(embed) else {
        return MAX_EMBED_TEXT;
    };
    let len =
        |value: &serde_json::Value| value.as_str().map_or(0, |text| text.encode_utf16().count());
    len(&value["title"])
        + len(&value["description"])
        + len(&value["author"]["name"])
        + len(&value["footer"]["text"])
        + value["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|field| len(&field["name"]) + len(&field["value"]))
            .sum::<usize>()
}

fn message(embeds: Vec<CreateEmbed>) -> CreateMessage {
    CreateMessage::new()
        .embeds(embeds)
        .allowed_mentions(CreateAllowedMentions::new())
}

struct Batch {
    embeds: Vec<CreateEmbed>,
    extras: Option<Extras>,
}

impl Batch {
    async fn into_message(mut self) -> CreateMessage {
        let Some(extras) = self.extras else {
            return message(self.embeds);
        };
        let attachments = match extras.attachments {
            Attachments::Ready(attachments) => attachments,
            Attachments::Saved(pictures) => {
                // Only the picture bytes for the next post enter memory.
                let attachments = tokio::task::spawn_blocking(move || pictures.load())
                    .await
                    .unwrap_or_default();
                if let Some(first) = attachments.first()
                    && let Some(embed) = self.embeds.pop()
                {
                    self.embeds.push(embed.attachment(&first.filename));
                }
                attachments
            }
        };
        message(self.embeds)
            .add_files(attachments)
            .components(extras.components)
    }
}

fn batches(posts: Vec<Post>) -> Vec<Batch> {
    let mut messages = Vec::new();
    let mut embeds = Vec::new();
    let mut text_len = 0;
    for Post { embed, extras } in posts {
        let len = embed_text_len(&embed);
        if !embeds.is_empty()
            && (extras.is_some() || embeds.len() == MAX_EMBEDS || text_len + len > MAX_EMBED_TEXT)
        {
            messages.push(Batch {
                embeds: std::mem::take(&mut embeds),
                extras: None,
            });
            text_len = 0;
        }
        if let Some(extras) = extras {
            messages.push(Batch {
                embeds: vec![embed],
                extras: Some(extras),
            });
        } else {
            embeds.push(embed);
            text_len += len;
        }
    }
    if !embeds.is_empty() {
        messages.push(Batch {
            embeds,
            extras: None,
        });
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_each_kind_with_live_switches_and_channel_exclusions() {
        let main = Route::Main.setting().0;
        let messages = Route::Messages.setting().0;
        let edited = Kind::MessageEdited.setting().0;
        assert!(!enabled());
        assert_eq!(destination(Kind::MessageEdited, None), None);
        control::set_for_test(ENABLED, Some("on"));
        control::set_for_test(main, Some("91"));
        for (kind, expected) in [
            (Kind::MessageDeleted, 1516778587204620390),
            (Kind::MemberRolesAdded, 1516778759162957904),
            (Kind::VoiceMoved, 1516778907276415036),
            (Kind::ChannelUpdated, 1516778907276415036),
            (Kind::RoleUpdated, 1516505208715214928),
            (Kind::MemberBanned, 1516778759162957904),
            (Kind::InviteCreated, 1516505208715214928),
        ] {
            assert_eq!(destination(kind, None), Some(ChannelId::new(expected)));
        }
        for &kind in Kind::ALL {
            let (key, _) = kind.setting();
            assert!(destination(kind, None).is_some(), "{key} defaults to on");
            control::set_for_test(key, Some("off"));
            assert_eq!(destination(kind, None), None, "{key} can be switched off");
            control::set_for_test(key, None);
        }
        control::set_for_test(IGNORE_CHANNELS, Some("41, 42"));
        for source in [42, 91, 1516778587204620390] {
            assert_eq!(
                destination(Kind::MessageEdited, Some(ChannelId::new(source))),
                None
            );
        }
        control::set_for_test(messages, Some("93"));
        assert_eq!(
            destination(Kind::MessageEdited, Some(ChannelId::new(43))),
            Some(ChannelId::new(93))
        );
        control::set_for_test(messages, Some(""));
        assert_eq!(
            destination(Kind::MessageEdited, None),
            Some(ChannelId::new(91))
        );
        control::set_for_test(edited, Some("off"));
        assert_eq!(destination(Kind::MessageEdited, None), None);
        assert_eq!(
            destination(Kind::MessageDeleted, None),
            Some(ChannelId::new(91))
        );
        control::set_for_test(main, Some(""));
        assert_eq!(destination(Kind::MessageDeleted, None), None);

        for key in [ENABLED, main, messages, edited, IGNORE_CHANNELS] {
            control::set_for_test(key, None);
        }
    }

    #[tokio::test]
    async fn a_raid_is_batched_in_order_and_controls_keep_their_own_post() {
        let post = |i: usize| Post::embed(CreateEmbed::new().description(i.to_string()));
        let mut burst: Vec<_> = (0..100).map(post).collect();
        burst.push(Post::with_extras(
            CreateEmbed::new().title("Message Deleted"),
            Vec::new(),
            vec![CreateActionRow::Buttons(Vec::new())],
        ));
        burst.push(post(100));
        let messages = batches(burst);
        assert_eq!(messages.len(), 12);
        let mut messages = messages.into_iter();
        for (i, batch) in messages.by_ref().take(10).enumerate() {
            let serial = serde_json::to_value(batch.into_message().await).unwrap();
            let embeds = serial["embeds"].as_array().unwrap();
            assert_eq!(embeds.len(), 10);
            assert_eq!(embeds[0]["description"], (i * 10).to_string());
        }
        let standalone =
            serde_json::to_value(messages.next().unwrap().into_message().await).unwrap();
        assert_eq!(standalone["embeds"][0]["title"], "Message Deleted");
        assert_eq!(standalone["components"].as_array().unwrap().len(), 1);
        assert_eq!(
            serde_json::to_value(messages.next().unwrap().into_message().await).unwrap()["embeds"]
                [0]["description"],
            "100"
        );
    }

    #[tokio::test]
    async fn batching_respects_the_combined_embed_text_limit() {
        let post = || {
            Post::embed(
                CreateEmbed::new()
                    .description("🎉".repeat(1000))
                    .title("Join"),
            )
        };
        let messages = batches(vec![post(), post(), post()]);
        assert_eq!(messages.len(), 2);
        assert_eq!(
            serde_json::to_value(messages.into_iter().next().unwrap().into_message().await)
                .unwrap()["embeds"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}
