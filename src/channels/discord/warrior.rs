//! The Warrior sign-up post in the arena (owner, 10 Dec 2026).
//!
//! One pinned post in the fight channel with two buttons: "Become a Warrior"
//! gives the role every battle lobby tags (the arena's games role, see
//! `battle::games_role_id`), "Stop the pings" takes it away again. The post is
//! put up and pinned by itself on ready when the channel has none, so there is
//! nothing to store: the pin is the record.

use serenity::all::{
    ButtonStyle, ChannelId, ComponentInteraction, Context, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateInteractionResponse, CreateInteractionResponseMessage, CreateMessage, GuildId,
    RoleId,
};

pub const PREFIX: &str = "warrior:";
const JOIN: &str = "warrior:join";
const LEAVE: &str = "warrior:leave";

const POST: &str = "⚔️ **Want in on every battle?**\n\
Tap **Become a Warrior** and you'll be tagged each time a battle lobby opens here. \
Changed your mind? **Stop the pings** takes the tag off.";

fn buttons() -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new(JOIN).label("Become a Warrior").emoji('⚔').style(ButtonStyle::Danger),
        CreateButton::new(LEAVE).label("Stop the pings").style(ButtonStyle::Secondary),
    ])
}

/// Puts the sign-up post up in the arena and pins it, unless a pinned one is
/// already there. Runs once per process.
pub async fn ensure_post(ctx: &Context, guilds: Vec<GuildId>) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, std::sync::atomic::Ordering::SeqCst) || super::battle::games_role_id().is_none() {
        return;
    }
    let bot = ctx.cache.current_user().id;
    for guild in guilds {
        let Some(channel) = super::battle::arena_or_none(ctx, guild).await else { continue };
        if let Err(err) = ensure_in(ctx, channel, bot).await {
            tracing::warn!("warrior: could not put up the sign-up post: {err}");
        }
    }
}

async fn ensure_in(ctx: &Context, channel: ChannelId, bot: serenity::all::UserId) -> anyhow::Result<()> {
    let pinned = channel.pins(&ctx.http).await?;
    if pinned.iter().any(|m| m.author.id == bot && has_join_button(m)) {
        return Ok(());
    }
    let post = channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .content(POST)
                .allowed_mentions(CreateAllowedMentions::new())
                .components(vec![buttons()]),
        )
        .await?;
    post.pin(&ctx.http).await?;
    Ok(())
}

fn has_join_button(message: &serenity::all::Message) -> bool {
    use serenity::all::ActionRowComponent;
    message.components.iter().flat_map(|row| &row.components).any(|c| {
        matches!(c, ActionRowComponent::Button(b) if matches!(&b.data, serenity::all::ButtonKind::NonLink { custom_id, .. } if custom_id == JOIN))
    })
}

/// What a press should do, and what to say back.
fn outcome(button: &str, has_role: bool) -> Option<(Option<bool>, &'static str)> {
    match (button, has_role) {
        (JOIN, false) => Some((Some(true), "⚔️ You're a **Warrior** now. You'll be tagged when the next battle opens.")),
        (JOIN, true) => Some((None, "You're already a Warrior. See you in the arena ⚔️")),
        (LEAVE, true) => Some((Some(false), "Done, no more battle pings. Come back any time.")),
        (LEAVE, false) => Some((None, "You're not getting battle pings.")),
        _ => None,
    }
}

pub async fn on_component(ctx: &Context, c: &ComponentInteraction) {
    let reply = |text: &str| {
        CreateInteractionResponse::Message(CreateInteractionResponseMessage::new().content(text).ephemeral(true))
    };
    let (Some(guild), Some(member), Some(role)) =
        (c.guild_id, c.member.as_ref(), super::battle::games_role_id().map(RoleId::new))
    else {
        let _ = c.create_response(&ctx.http, reply("Battle sign-ups are closed right now.")).await;
        return;
    };
    let Some((change, text)) = outcome(&c.data.custom_id, member.roles.contains(&role)) else { return };
    let result = match change {
        Some(true) => ctx.http.add_member_role(guild, c.user.id, role, Some("Warrior sign-up button")).await,
        Some(false) => ctx.http.remove_member_role(guild, c.user.id, role, Some("Warrior sign-up button")).await,
        None => Ok(()),
    };
    let text = match result {
        Ok(()) => text,
        Err(err) => {
            tracing::warn!("warrior: role change failed: {err}");
            "Couldn't change your role just now. Try again in a bit."
        }
    };
    let _ = c.create_response(&ctx.http, reply(text)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_toggle_the_role_only_when_needed() {
        assert_eq!(outcome(JOIN, false).unwrap().0, Some(true));
        assert_eq!(outcome(JOIN, true).unwrap().0, None);
        assert_eq!(outcome(LEAVE, true).unwrap().0, Some(false));
        assert_eq!(outcome(LEAVE, false).unwrap().0, None);
        assert!(outcome("warrior:other", true).is_none());
        assert!(JOIN.starts_with(PREFIX) && LEAVE.starts_with(PREFIX));
    }
}
