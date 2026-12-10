//! The Spoiler Shield for release week, plus Marvel week in the existing games.
//! OWNER: the spoiler agent. Keep these signatures (entry.rs calls them).
#![allow(unused_variables)]

use serenity::all::{ComponentInteraction, Context, Message};

pub const SCHEMA: &str = "";

/// Every message in an allowed channel. Returns true when the Shield hid the
/// message (the caller then skips other handlers for it).
pub async fn on_message(ctx: &Context, msg: &Message) -> bool {
    false
}

/// Buttons whose custom_id starts with `dd:spoiler:`. Returns true if handled.
pub async fn on_component(ctx: &Context, c: &ComponentInteraction) -> bool {
    false
}
