//! Private drawing links and the Discord message each link can post.

use std::future::Future;

use chrono::Utc;
use serenity::all::{
    Channel, ChannelId, ChannelType, CommandInteraction, Context, CreateActionRow,
    CreateAllowedMentions, CreateAttachment, CreateButton, CreateCommand, CreateMessage,
    EditInteractionResponse, Error as DiscordError, GuildChannel, GuildId, InteractionContext,
    Member, Nonce, PartialGuild, Permissions, Timestamp, UserId,
};

use super::art_store::{self as store, Canvas, Claim, Issue, Post, Store};
use super::control;

const DEFAULT_CHANNEL: ChannelId = ChannelId::new(1516534303968858312);
const DISABLED: &str = "Drawing is turned off right now.";
const CHECK_FAILED: &str = "Couldn't check your server membership. Try again.";
const CHANNEL_UNAVAILABLE: &str = "The bot can't access the art channel right now.";
const CHANNEL_PERMISSIONS: &str = "The bot needs permission to send drawings in the art channel.";
const BUSY: &str = "This drawing is already being posted. Check Discord and try again in a moment.";

pub fn enabled() -> bool {
    control::on("VIZIER_ART", true)
}

pub fn channel_id() -> ChannelId {
    art_channel(control::id("VIZIER_ART_CHANNEL"))
}

fn art_channel(setting: Option<u64>) -> ChannelId {
    setting
        .filter(|id| *id != 0)
        .map_or(DEFAULT_CHANNEL, ChannelId::new)
}

pub fn builder() -> CreateCommand {
    CreateCommand::new("art")
        .description("Open a canvas and share your drawing in the art channel")
        .contexts(vec![InteractionContext::Guild])
}

pub enum PostError {
    Unknown,
    Expired,
    AlreadyPosted(String),
    Busy,
    Cooldown,
    Disabled,
    Permission(&'static str),
    Failed,
    Unconfirmed,
}

impl PostError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Unknown => "Not found",
            Self::Expired => "This link has expired. Use /art again.",
            Self::AlreadyPosted(_) => "This drawing has already been posted.",
            Self::Busy => BUSY,
            Self::Cooldown => "Wait 60 seconds between drawings, then try again.",
            Self::Disabled => DISABLED,
            Self::Permission(message) => message,
            Self::Failed => "Couldn't post your drawing. Try again.",
            Self::Unconfirmed => {
                "Discord couldn't confirm the post. Check the channel for your drawing."
            }
        }
    }
}

fn panel_address() -> Option<String> {
    control::web::panel_url().filter(|address| {
        address.len() + "/art/".len() + 43 <= 512
            && reqwest::Url::parse(address).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.host().is_some()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
            })
    })
}

fn is_thread(kind: ChannelType) -> bool {
    matches!(
        kind,
        ChannelType::NewsThread | ChannelType::PublicThread | ChannelType::PrivateThread
    )
}

fn may_send(
    permissions: Permissions,
    thread: bool,
    locked_archive: bool,
    timed_out: bool,
    attachment: bool,
) -> bool {
    let send = if thread {
        Permissions::SEND_MESSAGES_IN_THREADS
    } else {
        Permissions::SEND_MESSAGES
    };
    !timed_out
        && permissions.contains(Permissions::VIEW_CHANNEL | send)
        && (!attachment || permissions.attach_files())
        && (!locked_archive || permissions.manage_threads())
}

async fn guild_channel(ctx: &Context, channel: ChannelId) -> Result<GuildChannel, &'static str> {
    match channel.to_channel(&ctx.http).await {
        Ok(Channel::Guild(room)) => Ok(room),
        _ => Err(CHANNEL_UNAVAILABLE),
    }
}

fn member_error(error: DiscordError) -> &'static str {
    if let DiscordError::Http(error) = error
        && error
            .status_code()
            .is_some_and(|status| status.as_u16() == 404)
    {
        "You must still be a member of this server."
    } else {
        CHECK_FAILED
    }
}

fn timed_out(member: &Member) -> bool {
    member
        .communication_disabled_until
        .is_some_and(|until| until > Timestamp::now())
}

async fn active_member(
    ctx: &Context,
    guild: GuildId,
    user: UserId,
) -> Result<Member, &'static str> {
    // Passing only HTTP bypasses cached membership and roles.
    let member = guild.member(&ctx.http, user).await.map_err(member_error)?;
    if timed_out(&member) {
        Err("You can't post drawings while timed out.")
    } else {
        Ok(member)
    }
}

struct PostingRoom {
    channel: GuildChannel,
    parent: Option<GuildChannel>,
    guild: PartialGuild,
}

impl PostingRoom {
    async fn load(ctx: &Context, channel: ChannelId) -> Result<Self, &'static str> {
        let channel = guild_channel(ctx, channel).await?;
        if !channel.is_text_based() {
            return Err(CHANNEL_PERMISSIONS);
        }
        let guild = channel.guild_id;
        let (guild, parent) = tokio::try_join!(
            async {
                guild
                    .to_partial_guild(&ctx.http)
                    .await
                    .map_err(|_| CHANNEL_UNAVAILABLE)
            },
            async {
                if !is_thread(channel.kind) {
                    return Ok(None);
                }
                let parent =
                    guild_channel(ctx, channel.parent_id.ok_or(CHANNEL_UNAVAILABLE)?).await?;
                if parent.guild_id != guild {
                    return Err(CHANNEL_UNAVAILABLE);
                }
                Ok(Some(parent))
            },
        )?;
        Ok(Self {
            channel,
            parent,
            guild,
        })
    }

    async fn permits(&self, ctx: &Context, member: &Member, attachment: bool) -> bool {
        let permissions = self
            .guild
            .user_permissions_in(self.parent.as_ref().unwrap_or(&self.channel), member);
        let locked = self
            .channel
            .thread_metadata
            .as_ref()
            .is_some_and(|meta| meta.archived && meta.locked);
        if !may_send(
            permissions,
            self.parent.is_some(),
            locked,
            timed_out(member),
            attachment,
        ) {
            return false;
        }
        self.channel.kind != ChannelType::PrivateThread
            || permissions.manage_threads()
            || self
                .channel
                .id
                .get_thread_member(&ctx.http, member.user.id, false)
                .await
                .is_ok()
    }

    async fn bot_permitted(&self, ctx: &Context, attachment: bool) -> bool {
        let bot = ctx.cache.current_user().id;
        match self.guild.id.member(&ctx.http, bot).await {
            Ok(member) => self.permits(ctx, &member, attachment).await,
            Err(_) => false,
        }
    }
}

async fn canvas_link(ctx: &Context, command: &CommandInteraction) -> Result<String, &'static str> {
    let guild = command.guild_id.ok_or("Use /art in a server channel.")?;
    if !enabled() {
        return Err(DISABLED);
    }
    let unavailable = "The canvas is unavailable right now.";
    let address = panel_address().ok_or(unavailable)?;
    let db = store::db().ok_or(unavailable)?;
    let user = command.user.id;
    let channel = command.channel_id;
    active_member(ctx, guild, user).await?;
    if !enabled() {
        return Err(DISABLED);
    }
    match db.issue(
        user.get(),
        guild.get(),
        channel.get(),
        Utc::now().timestamp(),
    ) {
        Ok(Issue::Open(token)) => Ok(format!("{address}/art/{token}")),
        Ok(Issue::Posting) => Err(BUSY),
        Err(_) => {
            tracing::warn!("art: could not open a canvas");
            Err(unavailable)
        }
    }
}

pub async fn command(ctx: &Context, command: &CommandInteraction) {
    if command.defer_ephemeral(&ctx.http).await.is_err() {
        tracing::warn!("art: could not defer the command");
        return;
    }
    let reply = EditInteractionResponse::new();
    let reply = match canvas_link(ctx, command).await {
        Ok(link) => reply
            .content(format!(
                "Your drawing goes to <#{}> with your name. A link appears here when possible. This canvas link is yours alone and works for 24 hours.",
                channel_id(),
            ))
            .components(vec![CreateActionRow::Buttons(vec![
                CreateButton::new_link(link).label("Open canvas"),
            ])]),
        Err(message) => reply.content(message),
    };
    if command.edit_response(&ctx.http, reply).await.is_err() {
        tracing::warn!("art: could not answer the command");
    }
}

fn drawing_message(user: UserId, png: Vec<u8>, nonce: String) -> CreateMessage {
    CreateMessage::new()
        .content(format!("🎨 Art by <@{user}>"))
        .add_file(
            CreateAttachment::bytes(png, "art.png").description("Drawing made on the /art canvas."),
        )
        .allowed_mentions(
            CreateAllowedMentions::new()
                .users([user])
                .replied_user(false),
        )
        .nonce(Nonce::String(nonce))
        .enforce_nonce(true)
}

fn link_message(user: UserId, post: Post) -> CreateMessage {
    CreateMessage::new()
        .content(format!("🎨 <@{user}> made some art: {}", post.url()))
        .allowed_mentions(CreateAllowedMentions::new().replied_user(false))
}

async fn send(ctx: &Context, canvas: &Canvas, png: Vec<u8>) -> Result<Post, PostError> {
    let channel = channel_id();
    let room = PostingRoom::load(ctx, channel)
        .await
        .map_err(PostError::Permission)?;
    if !room.bot_permitted(ctx, true).await {
        return Err(PostError::Permission(CHANNEL_PERMISSIONS));
    }
    let user = UserId::new(canvas.user);
    active_member(ctx, GuildId::new(canvas.guild), user)
        .await
        .map_err(PostError::Permission)?;
    if !enabled() {
        return Err(PostError::Disabled);
    }
    let message = channel
        .send_message(&ctx.http, drawing_message(user, png, canvas.nonce.clone()))
        .await
        .map_err(|_| {
            tracing::warn!("art: Discord did not confirm a drawing post");
            PostError::Failed
        })?;
    // Discord can return the same message when retrying a nonce. Use its
    // actual destination even if the panel setting changed between attempts.
    let mut guild = message.guild_id.unwrap_or(room.guild.id);
    if message.channel_id != channel
        && message.guild_id.is_none()
        && let Ok(actual) = guild_channel(ctx, message.channel_id).await
    {
        guild = actual.guild_id;
    }
    Ok(Post {
        guild: guild.get(),
        channel: message.channel_id.get(),
        message: message.id.get(),
    })
}

async fn can_link_to_origin(ctx: &Context, canvas: &Canvas) -> bool {
    let guild = GuildId::new(canvas.guild);
    let (Ok(member), Ok(room)) = tokio::join!(
        active_member(ctx, guild, UserId::new(canvas.user)),
        PostingRoom::load(ctx, ChannelId::new(canvas.channel)),
    ) else {
        return false;
    };
    room.guild.id == guild
        && !member.pending
        && room.permits(ctx, &member, false).await
        && room.bot_permitted(ctx, false).await
}

async fn send_link_back(ctx: &Context, canvas: &Canvas, post: Post) -> serenity::Result<()> {
    ChannelId::new(canvas.channel)
        .send_message(&ctx.http, link_message(UserId::new(canvas.user), post))
        .await?;
    Ok(())
}

async fn record_and_link(
    db: &Store,
    token: &str,
    post: Post,
    origin: u64,
    can_link: impl Future<Output = bool>,
    notify: impl Future<Output = serenity::Result<()>>,
) -> String {
    if db.finish(token, post, Utc::now().timestamp()).is_err() {
        // Keep the claim sealed after Discord has accepted the drawing.
        tracing::error!("art: could not record a drawing post");
    } else if origin != post.channel && can_link.await && notify.await.is_err() {
        tracing::warn!(
            channel = origin,
            "art: could not send a link back to the original channel"
        );
    }
    post.url()
}

pub async fn post(
    ctx: &Context,
    db: &Store,
    token: &str,
    png: Vec<u8>,
) -> Result<String, PostError> {
    let ctx = ctx.clone();
    let db = db.clone();
    let token = token.to_owned();
    // Let an accepted save finish even if its browser disconnects while Discord is replying.
    tokio::spawn(async move {
        if !enabled() {
            return Err(PostError::Disabled);
        }
        let claim = db.claim(&token, Utc::now().timestamp()).map_err(|_| {
            tracing::warn!("art: could not claim a drawing post");
            PostError::Failed
        })?;
        let canvas = match claim {
            Claim::Missing => return Err(PostError::Unknown),
            Claim::Expired => return Err(PostError::Expired),
            Claim::Posting => return Err(PostError::Busy),
            Claim::Unconfirmed => return Err(PostError::Unconfirmed),
            Claim::Cooldown => return Err(PostError::Cooldown),
            Claim::Posted(post) => return Err(PostError::AlreadyPosted(post.url())),
            Claim::Claimed(canvas) => canvas,
        };
        match send(&ctx, &canvas, png).await {
            Ok(post) => Ok(record_and_link(
                &db,
                &token,
                post,
                canvas.channel,
                can_link_to_origin(&ctx, &canvas),
                send_link_back(&ctx, &canvas, post),
            )
            .await),
            Err(error) => {
                if db.release(&token).is_err() {
                    tracing::error!("art: could not release a drawing post");
                }
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| PostError::Failed)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_permissions_require_view_and_the_right_send_permission() {
        let text = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
        let thread = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS;
        assert!(may_send(text, false, false, false, false));
        assert!(may_send(thread, true, false, false, false));
        assert!(!may_send(text, true, false, false, false));
        assert!(!may_send(thread, false, false, false, false));
        assert!(!may_send(
            Permissions::SEND_MESSAGES,
            false,
            false,
            false,
            false
        ));
        assert!(!may_send(text, false, false, true, false));
        assert!(!may_send(thread, true, true, false, false));
        assert!(may_send(
            thread | Permissions::MANAGE_THREADS,
            true,
            true,
            false,
            false
        ));
        assert!(!may_send(text, false, false, false, true));
        assert!(may_send(
            text | Permissions::ATTACH_FILES,
            false,
            false,
            false,
            true
        ));
        assert!(may_send(
            thread | Permissions::ATTACH_FILES,
            true,
            false,
            false,
            true
        ));
    }

    #[test]
    fn art_channel_defaults_for_missing_empty_and_zero_settings() {
        for value in [None, "".parse().ok(), Some(0)] {
            assert_eq!(art_channel(value).get(), 1516534303968858312);
        }
        assert_eq!(art_channel(Some(42)).get(), 42);
        let sections = super::super::control::catalog::sections();
        let setting = sections
            .iter()
            .find(|s| s.id == "art")
            .unwrap()
            .settings
            .iter()
            .find(|s| s.key == "VIZIER_ART_CHANNEL")
            .unwrap();
        assert!(matches!(
            setting.kind,
            super::super::control::catalog::Kind::Channel
        ));
        assert_eq!(
            setting.default.parse::<u64>().unwrap(),
            DEFAULT_CHANNEL.get()
        );
    }

    #[test]
    fn art_command_is_for_everyone_in_the_server() {
        let command = serde_json::to_value(builder()).unwrap();
        assert_eq!(command["contexts"], serde_json::json!([0]));
        assert!(command["default_member_permissions"].is_null());
        assert!(command["options"].as_array().is_none_or(Vec::is_empty));
    }

    #[test]
    fn art_message_mentions_only_the_artist_and_has_alt_text() {
        let message = drawing_message(UserId::new(42), vec![1, 2, 3], "art-post".into());
        let message = serde_json::to_value(message).unwrap();
        assert_eq!(message["content"], "🎨 Art by <@42>");
        assert_eq!(
            message["allowed_mentions"],
            serde_json::json!({ "parse": [], "users": ["42"], "roles": [], "replied_user": false }),
        );
        assert_eq!(message["attachments"][0]["filename"], "art.png");
        assert_eq!(
            message["attachments"][0]["description"],
            "Drawing made on the /art canvas."
        );
    }

    const POST: Post = Post {
        guild: 10,
        channel: 20,
        message: 30,
    };

    #[test]
    fn art_link_back_has_the_discord_message_link_and_pings_nobody() {
        let message = serde_json::to_value(link_message(UserId::new(42), POST)).unwrap();
        assert_eq!(
            message["content"],
            "🎨 <@42> made some art: https://discord.com/channels/10/20/30"
        );
        assert_eq!(
            message["allowed_mentions"],
            serde_json::json!({ "parse": [], "users": [], "roles": [], "replied_user": false }),
        );
    }

    fn reserved(origin: u64) -> (Store, String) {
        let db = Store::in_memory().unwrap();
        let now = Utc::now().timestamp();
        let Issue::Open(token) = db.issue(42, POST.guild, origin, now).unwrap() else {
            panic!("expected a canvas");
        };
        assert!(matches!(db.claim(&token, now).unwrap(), Claim::Claimed(_)));
        (db, token)
    }

    #[tokio::test]
    async fn art_skips_link_back_in_the_art_channel() {
        let (db, token) = reserved(POST.channel);
        let url = record_and_link(
            &db,
            &token,
            POST,
            POST.channel,
            async { panic!("no permission check needed in the art channel") },
            async { panic!("no link back needed in the art channel") },
        )
        .await;
        assert_eq!(url, POST.url());
    }

    #[tokio::test]
    async fn art_skips_link_back_in_a_read_only_channel() {
        let (db, token) = reserved(41);
        let url = record_and_link(&db, &token, POST, 41, async { false }, async {
            panic!("must skip the link back")
        })
        .await;
        assert_eq!(url, POST.url());
        assert_eq!(
            db.lookup(&token, Utc::now().timestamp()).unwrap(),
            store::Lookup::Posted(POST)
        );
    }

    #[tokio::test]
    async fn art_keeps_a_successful_post_when_the_link_back_fails() {
        let (db, token) = reserved(41);
        let url = record_and_link(&db, &token, POST, 41, async { true }, async {
            assert_eq!(
                db.claim(&token, Utc::now().timestamp()).unwrap(),
                Claim::Posted(POST)
            );
            Err(DiscordError::Other("could not send the link back"))
        })
        .await;
        assert_eq!(url, POST.url());
        assert_eq!(
            db.lookup(&token, Utc::now().timestamp()).unwrap(),
            store::Lookup::Posted(POST)
        );
    }
}
