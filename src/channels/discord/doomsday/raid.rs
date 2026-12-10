//! Doom's raids: a card with his health bar, buttons to hit him, channel
//! takeovers when the server loses, and the Final Battle on 31 Dec.
//! OWNER: the raid agent. Keep these signatures (entry.rs / finale.rs call them).
#![allow(unused_variables)]

use serenity::all::{ComponentInteraction, Context, Message};
use rusqlite::Connection;

pub const SCHEMA: &str = "";

/// Buttons whose custom_id starts with `dd:raid:`. Returns true if handled.
pub async fn on_component(ctx: &Context, c: &ComponentInteraction) -> bool {
    false
}

/// Called about every 30 s while the event runs: starts raids at their times,
/// updates the open raid's card, ends it, and opens the Final Battle at
/// `final_at`.
pub async fn tick(ctx: &Context, now: i64) {}

/// Channels Doom holds right now.
pub fn taken_channels(conn: &Connection) -> rusqlite::Result<Vec<u64>> {
    Ok(Vec::new())
}

/// Give every taken channel its name back (event switched off, or the end).
pub async fn release_all(ctx: &Context) {}
