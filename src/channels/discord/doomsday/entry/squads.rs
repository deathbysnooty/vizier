//! Private squad controls and invitations.

use chrono::Utc;
use serenity::all::{
    ActionRowComponent, ComponentInteraction, ComponentInteractionDataKind, Context,
    CreateActionRow, CreateAllowedMentions, CreateInputText, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, CreateModal, CreateSelectMenu,
    CreateSelectMenuKind, EditInteractionResponse, InputTextStyle, ModalInteraction,
};

use super::super::{db, squad_renames_close_at, squad_size, squads_at, squads_enabled, squads_open};
use super::{button, event_button, navigation, squad};

const PREFIX: &str = "dd:squad:";

struct Panel {
    text: String,
    rows: Vec<CreateActionRow>,
}

impl Panel {
    fn text(text: impl Into<String>, now: i64) -> Self {
        Self {
            text: text.into(),
            rows: vec![navigation(now)],
        }
    }

    fn buttons(&mut self, buttons: Vec<serenity::all::CreateButton>) {
        self.rows.push(CreateActionRow::Buttons(buttons));
    }

    fn message(self) -> CreateInteractionResponse {
        CreateInteractionResponse::Message(
            CreateInteractionResponseMessage::new()
                .content(self.text)
                .components(self.rows)
                .allowed_mentions(CreateAllowedMentions::new())
                .ephemeral(true),
        )
    }

    fn edit(self) -> EditInteractionResponse {
        EditInteractionResponse::new()
            .content(self.text)
            .components(self.rows)
            .allowed_mentions(CreateAllowedMentions::new())
    }
}

fn failure(err: anyhow::Error, now: i64) -> Panel {
    if let Some(notice) = err.downcast_ref::<squad::Notice>() {
        return Panel::text(notice.0, now);
    }
    tracing::warn!(%err, "doomsday: squad action failed");
    Panel::text("Couldn't update squads. Try again in a bit?", now)
}

fn invite_buttons(id: i64) -> Vec<serenity::all::CreateButton> {
    vec![
        button(format!("{PREFIX}accept:{id}"), "Accept"),
        button(format!("{PREFIX}decline:{id}"), "Decline"),
    ]
}

fn menu(user: u64, now: i64, note: &str) -> anyhow::Result<Panel> {
    let store = db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
    let conn = store.lock();
    let mut panel = Panel::text(note, now);
    if let Some(squad) = squad::of(&conn, user)? {
        let id = squad.id;
        let roster = squad::roster(&conn, id)?;
        let names = roster
            .iter()
            .map(|member| {
                if *member == squad.owner {
                    format!("<@{member}> (owner)")
                } else {
                    format!("<@{member}>")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        panel.text.push_str(&format!(
            "**{}** · {}/{} members\n{names}",
            squad.name,
            roster.len(),
            squad_size()
        ));
        let mut actions = vec![button(format!("{PREFIX}leave:{id}"), "Leave squad")];
        if roster.len() < squad_size() {
            actions.insert(0, button(format!("{PREFIX}invite:{id}"), "Invite"));
        }
        if squad.owner == user {
            if now < squad_renames_close_at() {
                actions.push(button(format!("{PREFIX}rename:{id}"), "Rename"));
            }
            if roster.len() > 1 {
                actions.push(button(format!("{PREFIX}kick:{id}"), "Kick member"));
            }
        }
        panel.buttons(actions);
    } else {
        panel
            .text
            .push_str("**Squads** · Create one or accept an invite.");
        panel.buttons(vec![button(format!("{PREFIX}create"), "Create squad")]);
        for (id, name) in squad::invitations(&conn, user, 3)? {
            panel.text.push_str(&format!("\nInvite to **{name}**"));
            panel.buttons(vec![
                button(format!("{PREFIX}accept:{id}"), &format!("Join {name}")),
                button(format!("{PREFIX}decline:{id}"), &format!("Decline {name}")),
            ]);
        }
    }
    Ok(panel)
}

fn with_note(user: u64, now: i64, note: &str) -> Panel {
    menu(user, now, note).unwrap_or_else(|err| failure(err, now))
}

fn form(action: &str, title: &str, name: Option<&str>) -> CreateInteractionResponse {
    let field = CreateInputText::new(InputTextStyle::Short, "Squad name", "name")
        .min_length(3)
        .max_length(24)
        .required(true);
    let field = if let Some(name) = name {
        field.value(name)
    } else {
        field
    };
    CreateInteractionResponse::Modal(
        CreateModal::new(format!("{PREFIX}form:{action}"), title)
            .components(vec![CreateActionRow::InputText(field)]),
    )
}

fn no_access(now: i64) -> Panel {
    if !squads_enabled() {
        return Panel::text("This action is unavailable. Open /doomsday to keep playing.", now);
    }
    Panel::text(
        format!(
            "Squads open <t:{}:f> and close when Doomsday ends.",
            squads_at()
        ),
        now,
    )
}

pub async fn on_component(ctx: &Context, c: &ComponentInteraction) {
    let now = Utc::now().timestamp();
    let id = c.data.custom_id.strip_prefix(PREFIX).unwrap_or_default();
    let (action, key) = id.split_once(':').unwrap_or((id, ""));
    let key = key.parse::<i64>().ok();
    if !squads_open(now) {
        let _ = c.create_response(&ctx.http, no_access(now).message()).await;
        return;
    }
    let event_guild = super::super::event_guild(ctx);
    if c.guild_id.is_none() && matches!(action, "accept" | "decline") {
        if c.defer_ephemeral(&ctx.http).await.is_err() {
            return;
        }
        let mut panel = Panel::text(
            "Open Squads in the event server to answer this invite.",
            now,
        );
        if let (Some(guild), Some(invite)) = (event_guild, key)
            && tokio::time::timeout(
                std::time::Duration::from_secs(5),
                guild.member(ctx, c.user.id),
            )
            .await
            .is_ok_and(|member| member.is_ok())
        {
            panel = reply_to_invite(c.user.id.get(), invite, action == "accept", now)
                .unwrap_or_else(|err| failure(err, now));
        }
        let _ = c.edit_response(&ctx.http, panel.edit()).await;
        return;
    }
    if event_guild.is_none() || c.guild_id != event_guild {
        let _ = c
            .create_response(
                &ctx.http,
                Panel::text("Open Squads from /doomsday in the event server.", now).message(),
            )
            .await;
        return;
    }

    if let ("invite-user", Some(id)) = (action, key) {
        deliver_invite(ctx, c, id, now).await;
        return;
    }

    let response = interact(c, action, key, now).unwrap_or_else(|err| failure(err, now).message());
    let _ = c.create_response(&ctx.http, response).await;
}

fn interact(
    c: &ComponentInteraction,
    action: &str,
    key: Option<i64>,
    now: i64,
) -> anyhow::Result<CreateInteractionResponse> {
    let user = c.user.id.get();
    let store = db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
    match (action, key) {
        ("create", _) => {
            anyhow::ensure!(
                squad::id_of(&store.lock(), user)?.is_none(),
                squad::Notice("You're already in a squad.")
            );
            Ok(form("create", "Create a squad", None))
        }
        ("rename", Some(id)) => {
            anyhow::ensure!(
                now < squad_renames_close_at(),
                squad::Notice("Squad names are locked after 26 Dec IST.")
            );
            let squad = squad::of(&store.lock(), user)?
                .filter(|s| s.id == id && s.owner == user)
                .ok_or(squad::Notice("Only the squad owner can rename it."))?;
            Ok(form(
                &format!("rename:{id}"),
                "Rename your squad",
                Some(&squad.name),
            ))
        }
        ("invite" | "kick", Some(id)) => {
            let squad = squad::of(&store.lock(), user)?
                .filter(|s| s.id == id)
                .ok_or(squad::Notice("You're no longer in that squad."))?;
            let (title, action) = if action == "kick" {
                anyhow::ensure!(
                    squad.owner == user,
                    squad::Notice("Only the squad owner can kick members.")
                );
                ("Who should leave the squad?", "kick-user")
            } else {
                ("Who's joining the squad?", "invite-user")
            };
            let mut panel = Panel::text(title, now);
            panel.rows.push(CreateActionRow::SelectMenu(
                CreateSelectMenu::new(
                    format!("{PREFIX}{action}:{id}"),
                    CreateSelectMenuKind::User {
                        default_users: None,
                    },
                )
                .placeholder("Choose a member")
                .min_values(1)
                .max_values(1),
            ));
            Ok(panel.message())
        }
        ("leave", Some(id)) => {
            squad::leave(&mut store.lock(), user, id, now)?;
            Ok(with_note(user, now, "You left the squad.\n").message())
        }
        ("kick-user", Some(id)) => {
            let ComponentInteractionDataKind::UserSelect { values } = &c.data.kind else {
                anyhow::bail!(squad::Notice("Choose a member first."));
            };
            let target = values
                .first()
                .ok_or(squad::Notice("Choose a member first."))?;
            squad::kick(&store.lock(), user, id, target.get())?;
            Ok(with_note(user, now, "Member removed.\n").message())
        }
        ("accept" | "decline", Some(id)) => {
            Ok(reply_to_invite(user, id, action == "accept", now)?.message())
        }
        _ => Ok(with_note(user, now, "").message()),
    }
}

fn reply_to_invite(user: u64, id: i64, accept: bool, now: i64) -> anyhow::Result<Panel> {
    let store = db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
    let squad = squad::respond(&mut store.lock(), user, id, accept, squad_size(), now)?;
    let note = squad.map_or_else(
        || "Invite declined.\n".into(),
        |s| format!("You joined **{}**.\n", s.name),
    );
    Ok(with_note(user, now, &note))
}

async fn deliver_invite(ctx: &Context, c: &ComponentInteraction, id: i64, now: i64) {
    if c.defer_ephemeral(&ctx.http).await.is_err() {
        return;
    }
    let stored = (|| -> anyhow::Result<_> {
        let ComponentInteractionDataKind::UserSelect { values } = &c.data.kind else {
            anyhow::bail!(squad::Notice("Choose a member first."));
        };
        let target = values
            .first()
            .and_then(|id| c.data.resolved.users.get(id))
            .filter(|user| !user.bot)
            .ok_or(squad::Notice("Choose a member to invite."))?;
        let store = db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
        let mut conn = store.lock();
        let squad = squad::of(&conn, c.user.id.get())?
            .filter(|s| s.id == id)
            .ok_or(squad::Notice("You're no longer in that squad."))?;
        let invite = squad::invite(
            &mut conn,
            c.user.id.get(),
            target.id.get(),
            squad_size(),
            now,
        )?;
        Ok((target, squad.name, invite))
    })();
    let panel = match stored {
        Ok((target, name, invite)) => {
            let mut buttons = invite_buttons(invite);
            buttons.push(event_button());
            let message = CreateMessage::new()
                .content(format!("🫂 You're invited to **{name}** in Doomsday. In?"))
                .components(vec![CreateActionRow::Buttons(buttons)])
                .allowed_mentions(CreateAllowedMentions::new());
            let dm = target.dm(&ctx.http, message).await;
            let note = if dm.is_ok() {
                "Invite sent.\n"
            } else {
                "Invite saved. Ask them to open **Doomsday → Squads** in the server.\n"
            };
            with_note(c.user.id.get(), now, note)
        }
        Err(err) => failure(err, now),
    };
    let _ = c.edit_response(&ctx.http, panel.edit()).await;
}

pub async fn on_modal(ctx: &Context, modal: &ModalInteraction) {
    let now = Utc::now().timestamp();
    let user = modal.user.id.get();
    let panel = if !squads_open(now) {
        no_access(now)
    } else {
        let result = (|| -> anyhow::Result<_> {
            anyhow::ensure!(
                modal
                    .guild_id
                    .is_some_and(|id| super::super::event_guild(ctx) == Some(id)),
                squad::Notice("Open Squads from /doomsday in the event server.")
            );
            let name = modal
                .data
                .components
                .iter()
                .flat_map(|row| &row.components)
                .find_map(|field| match field {
                    ActionRowComponent::InputText(input) if input.custom_id == "name" => {
                        input.value.as_deref()
                    }
                    _ => None,
                })
                .ok_or(squad::Notice("Enter a squad name first."))?;
            let store = db().ok_or_else(|| anyhow::anyhow!("event store closed"))?;
            match modal.data.custom_id.strip_prefix("dd:squad:form:") {
                Some("create") => {
                    squad::create(&mut store.lock(), user, name, now)?;
                    Ok(with_note(user, now, "Squad created.\n"))
                }
                Some(action) => {
                    let id = action
                        .strip_prefix("rename:")
                        .and_then(|id| id.parse().ok())
                        .ok_or(squad::Notice("Open Squads and try again."))?;
                    squad::rename(&store.lock(), user, id, name, now)?;
                    Ok(with_note(user, now, "Squad renamed.\n"))
                }
                None => anyhow::bail!(squad::Notice("Open Squads and try again.")),
            }
        })();
        result.unwrap_or_else(|err| failure(err, now))
    };
    let _ = modal.create_response(&ctx.http, panel.message()).await;
}
