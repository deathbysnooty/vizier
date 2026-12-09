use std::fmt::Write as _;

use serenity::all::{
    Channel, ChannelId, CommandDataOption, CommandDataOptionValue, CommandInteraction, Context,
    CreateEmbed, CreateEmbedAuthor, CreateEmbedFooter, CreateMessage, EditMessage, GuildId,
    MessageId, Timestamp, UserId,
};

use super::{
    Case, Kind, ModError, ModResult, TargetProfile, control, db, discord_status, duration_words,
    failed, quiet_mentions,
};

const LOG_CHANNEL_ID: u64 = 1_516_779_799_865_987_101;
const COMMAND_BLUE: u32 = 0x3498db;

fn action_colour(kind: Kind) -> u32 {
    match kind {
        Kind::Warn => 0xffbf00,
        Kind::Timeout => 0xf57c00,
        Kind::Kick => 0xe64a19,
        Kind::Ban | Kind::Softban => 0xd32f2f,
        Kind::Unwarn | Kind::Untimeout | Kind::Unban | Kind::ExpiredUnban => 0x2eae71,
        Kind::Note | Kind::Reason => 0x8e9de8,
    }
}

fn escape_markdown(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '`' | '~' | '|' | '<' | '>' | '[' | ']' | '#' | '-'
        ) {
            result.push('\\');
        }
        result.push(c);
    }
    result
}

fn escaped_name(name: &str) -> String {
    escape_markdown(&name.replace(['\n', '\r'], " "))
}

fn reason_text(case: &Case) -> &str {
    if case.reason.is_empty() {
        "No reason given"
    } else {
        &case.reason
    }
}

fn public_embed(case: &Case, show_reason: bool) -> Option<CreateEmbed> {
    let title = match case.kind {
        Kind::Warn => "⚠️ Warned",
        Kind::Timeout => "⏳ Timed out",
        Kind::Kick => "👢 Kicked",
        Kind::Ban => "🔨 Banned",
        Kind::Softban => "🔨 Softbanned",
        _ => return None,
    };
    let mut embed = CreateEmbed::new()
        .title(title)
        .colour(action_colour(case.kind))
        .field(
            "Member",
            format!(
                "<@{}> ({})",
                case.target_id,
                escaped_name(&case.target_name)
            ),
            false,
        );
    if show_reason {
        embed = embed.field("Reason", reason_text(case), false);
    }
    if let Some(length) = case.duration_secs {
        embed = embed.field("Duration", duration_words(length), true);
    }
    Some(
        embed
            .field("Moderator", format!("<@{}>", case.moderator_id), true)
            .footer(CreateEmbedFooter::new(format!("Case #{}", case.id))),
    )
}

pub(super) async fn public_notice(ctx: &Context, channel: ChannelId, case: &Case) {
    if !control::on("VIZIER_MOD_PUBLIC", true) {
        return;
    }
    let Some(embed) = public_embed(case, control::on("VIZIER_MOD_PUBLIC_REASON", true)) else {
        return;
    };
    if let Err(error) = channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(embed)
                .allowed_mentions(quiet_mentions()),
        )
        .await
    {
        tracing::warn!(case = case.id, %error, "mod: could not post the public notice");
    }
}

fn case_log_embed(case: &Case, profile: Option<&TargetProfile>) -> CreateEmbed {
    let name = profile.map_or(case.target_name.as_str(), |profile| {
        profile.username.as_str()
    });
    let mut author = CreateEmbedAuthor::new(format!(
        "Case {} | {} | {}",
        case.id,
        case.kind.label(),
        escaped_name(name),
    ));
    if let Some(profile) = profile {
        author = author.icon_url(&profile.avatar);
    }
    let colour = if case.kind == Kind::Warn {
        0xfee75c
    } else {
        action_colour(case.kind)
    };
    let mut embed = CreateEmbed::new()
        .author(author)
        .colour(colour)
        .field("User", format!("<@{}>", case.target_id), true)
        .field("Moderator", format!("<@{}>", case.moderator_id), true)
        .field("Reason", reason_text(case), true)
        .footer(CreateEmbedFooter::new(format!("ID: {}", case.target_id)));
    if let Some(length) = case.duration_secs {
        embed = embed.field("Duration", duration_words(length), false);
    }
    if let Ok(timestamp) = Timestamp::from_unix_timestamp(case.created_at) {
        embed = embed.timestamp(timestamp);
    }
    embed
}

async fn log_embed(ctx: &Context, case: &Case) -> CreateEmbed {
    if let Some(profile) = &case.target_profile {
        return case_log_embed(case, Some(profile));
    }
    // Old cases only stored the display name. A deleted account can no longer
    // be fetched, so retain the recorded name if Discord has no profile.
    let profile = UserId::new(case.target_id)
        .to_user(ctx)
        .await
        .ok()
        .map(|user| {
            let avatar = user.face();
            TargetProfile {
                username: user.name,
                avatar,
            }
        });
    case_log_embed(case, profile.as_ref())
}

async fn log_channel(ctx: &Context, guild: GuildId) -> Option<ChannelId> {
    let id = match control::var("VIZIER_MOD_LOG_CHANNEL") {
        Some(value) => value.parse::<u64>().ok()?,
        None if control::origin("VIZIER_MOD_LOG_CHANNEL") == control::Origin::Panel => return None,
        None => LOG_CHANNEL_ID,
    };
    if id == 0 {
        return None;
    }
    let channel = ChannelId::new(id);
    match channel.to_channel(ctx).await {
        Ok(Channel::Guild(channel)) if channel.guild_id == guild => Some(channel.id),
        _ => {
            tracing::warn!(%guild, %channel, "mod: log channel is unavailable in this server");
            None
        }
    }
}

pub(super) async fn post_log(ctx: &Context, case: &Case) {
    let Some(channel) = log_channel(ctx, GuildId::new(case.guild_id)).await else {
        return;
    };
    let message = channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(log_embed(ctx, case).await)
                .allowed_mentions(quiet_mentions()),
        )
        .await;
    match message {
        Ok(message) => {
            if let Err(error) = db().and_then(|db| {
                Ok(db
                    .lock()
                    .set_log(case.id, channel.get(), message.id.get())?)
            }) {
                tracing::error!(case = case.id, %error, "mod: could not save the log message");
            }
        }
        Err(error) => tracing::warn!(case = case.id, %error, "mod: could not post the case log"),
    }
}

pub(super) async fn update_log(ctx: Option<&Context>, case: &Case) -> ModResult<()> {
    let (Some(channel), Some(message)) = (case.log_channel_id, case.log_message_id) else {
        return Ok(());
    };
    let ctx = ctx.ok_or_else(|| {
        ModError::Unavailable("Discord is unavailable. Try again to update the case log.".into())
    })?;
    let result = ChannelId::new(channel)
        .edit_message(
            &ctx.http,
            MessageId::new(message),
            EditMessage::new()
                .embed(log_embed(ctx, case).await)
                .allowed_mentions(quiet_mentions()),
        )
        .await;
    match result {
        Ok(_) => Ok(()),
        Err(error) if matches!(discord_status(&error), Some((404, 10003 | 10008))) => {
            tracing::warn!(case = case.id, "mod: the original case log post is gone");
            Ok(())
        }
        Err(error) => Err(failed(error)),
    }
}

fn command_line(name: &str, options: &[CommandDataOption]) -> String {
    use CommandDataOptionValue::{Boolean, Channel, Integer, String, User};

    let mut line = format!("/{name}");
    for option in options {
        let value = match &option.value {
            Boolean(value) => value.to_string(),
            Channel(value) => value.to_string(),
            Integer(value) => value.to_string(),
            String(value) => value.clone(),
            User(value) => value.to_string(),
            _ => continue,
        };
        let _ = write!(line, " {}: {value}", option.name);
    }
    line
}

fn command_log_embed(
    command: &str,
    options: &[CommandDataOption],
    source: ChannelId,
    moderator: &str,
    avatar: String,
) -> CreateEmbed {
    let line = escape_markdown(&command_line(command, options));
    CreateEmbed::new()
        .colour(COMMAND_BLUE)
        .author(CreateEmbedAuthor::new(escaped_name(moderator)).icon_url(avatar))
        .description(format!("Used `{command}` command in <#{source}>\n{line}"))
}

pub(super) async fn post_command_log(ctx: &Context, command: &CommandInteraction, guild: GuildId) {
    if !control::on("VIZIER_MOD_COMMAND_LOG", true) {
        return;
    }
    let Some(channel) = log_channel(ctx, guild).await else {
        return;
    };
    let (name, avatar) = command.member.as_ref().map_or_else(
        || (command.user.name.as_str(), command.user.face()),
        |member| (member.display_name(), member.face()),
    );
    let embed = command_log_embed(
        &command.data.name,
        &command.data.options,
        command.channel_id,
        name,
        avatar,
    );
    if let Err(error) = channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(embed)
                .allowed_mentions(quiet_mentions()),
        )
        .await
    {
        tracing::warn!(command = %command.data.name, %error, "mod: could not post the command log");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json, to_value};
    use serenity::all::{Embed, MessageType};

    use super::super::super::msglog_gone::automod_alert;
    use super::super::{draft, store::Store};
    use super::*;

    fn case(kind: Kind, duration_secs: Option<i64>) -> Case {
        let mut draft = draft(1, kind, (3, "Example_Member"), (2, "Mod"), "Example reason");
        draft.created_at = 1_760_000_000;
        draft.duration_secs = duration_secs;
        draft.target_profile = Some(TargetProfile {
            username: "prime_kiwi_78276".into(),
            avatar: "https://cdn.discordapp.com/embed/avatars/0.png".into(),
        });
        Store::in_memory().unwrap().record(&draft, 139).unwrap()
    }

    fn wire_embed(builder: CreateEmbed) -> Embed {
        from_value(to_value(builder).unwrap()).unwrap()
    }

    #[test]
    fn public_notice_has_action_titles_and_case_fields() {
        for (kind, length, title, colour) in [
            (Kind::Warn, None, "⚠️ Warned", 0xffbf00),
            (Kind::Timeout, Some(60), "⏳ Timed out", 0xf57c00),
            (Kind::Kick, None, "👢 Kicked", 0xe64a19),
            (Kind::Ban, None, "🔨 Banned", 0xd32f2f),
            (Kind::Ban, Some(60), "🔨 Banned", 0xd32f2f),
            (Kind::Softban, None, "🔨 Softbanned", 0xd32f2f),
        ] {
            let case = case(kind, length);
            let embed = wire_embed(public_embed(&case, true).unwrap());
            assert_eq!(embed.title.as_deref(), Some(title));
            assert_eq!(embed.colour.unwrap().0, colour);
            assert_eq!(embed.footer.unwrap().text, "Case #139");
            let fields: Vec<_> = embed
                .fields
                .iter()
                .map(|f| (f.name.as_str(), f.value.as_str()))
                .collect();
            assert!(fields.contains(&("Member", r"<@3> (Example\_Member)")));
            assert!(fields.contains(&("Reason", "Example reason")));
            assert!(fields.contains(&("Moderator", "<@2>")));
            assert_eq!(fields.contains(&("Duration", "1 minute")), length.is_some());

            let hidden = wire_embed(public_embed(&case, false).unwrap());
            assert_eq!(hidden.fields.len(), fields.len() - 1);
            assert!(hidden.fields.iter().all(|field| field.name != "Reason"));
        }
        for kind in [
            Kind::Unban,
            Kind::Untimeout,
            Kind::Unwarn,
            Kind::ExpiredUnban,
        ] {
            assert!(public_embed(&case(kind, None), true).is_none());
        }
    }

    #[test]
    fn case_log_matches_dyno_layout() {
        let warning = case(Kind::Warn, None);
        let embed = wire_embed(case_log_embed(&warning, warning.target_profile.as_ref()));
        let author = embed.author.unwrap();
        assert_eq!(author.name, r"Case 139 | Warn | prime\_kiwi\_78276");
        assert_eq!(
            author.icon_url,
            warning.target_profile.map(|profile| profile.avatar)
        );
        assert_eq!(embed.colour.unwrap().0, 0xfee75c);
        assert_eq!(
            embed.timestamp.unwrap().unix_timestamp(),
            warning.created_at
        );
        assert_eq!(embed.footer.unwrap().text, "ID: 3");
        let fields: Vec<_> = embed
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.value.as_str(), f.inline))
            .collect();
        assert_eq!(
            fields,
            [
                ("User", "<@3>", true),
                ("Moderator", "<@2>", true),
                ("Reason", "Example reason", true)
            ]
        );

        let timeout = case(Kind::Timeout, Some(3600));
        let embed = wire_embed(case_log_embed(&timeout, timeout.target_profile.as_ref()));
        let duration = &embed.fields[3];
        assert_eq!(
            (duration.name.as_str(), duration.value.as_str()),
            ("Duration", "1 hour")
        );
    }

    fn command_log() -> Embed {
        let options = from_value::<Vec<CommandDataOption>>(json!([
            { "type": 6, "name": "user", "value": "1291000000000000000" },
            { "type": 3, "name": "reason", "value": "example reason" },
            { "type": 3, "name": "duration", "value": "1h" },
            { "type": 4, "name": "delete_messages", "value": 3600 },
            { "type": 5, "name": "softban", "value": false }
        ]))
        .unwrap();
        wire_embed(command_log_embed(
            "ban",
            &options,
            ChannelId::new(17),
            "Moderator",
            "https://cdn.discordapp.com/embed/avatars/1.png".into(),
        ))
    }

    #[test]
    fn command_log_includes_full_top_level_invocation() {
        let embed = command_log();
        assert_eq!(embed.colour.unwrap().0, COMMAND_BLUE);
        assert_eq!(embed.author.unwrap().name, "Moderator");
        assert_eq!(
            embed.description.as_deref(),
            Some(
                "Used `ban` command in <#17>\n/ban user: 1291000000000000000 reason: example reason duration: 1h delete\\_messages: 3600 softban: false"
            )
        );
    }

    #[test]
    fn moderation_log_embeds_are_ignored_by_the_automod_reader() {
        let warning = case(Kind::Warn, None);
        let embeds = [
            wire_embed(case_log_embed(&warning, warning.target_profile.as_ref())),
            command_log(),
        ];
        assert!(automod_alert(MessageType::Regular, &embeds).is_none());
        assert!(automod_alert(MessageType::AutoModAction, &embeds).is_none());
    }
}
