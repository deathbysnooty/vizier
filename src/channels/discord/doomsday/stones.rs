//! The six Stones: drops in chat with a riddle, first right answer claims,
//! Stone Clash to win one off its holder, a daily payout for holding.
//! OWNER: the stones agent. Keep these signatures (entry.rs calls them).
#![allow(unused_variables)]

use serenity::all::{ComponentInteraction, Context, Message};
use rusqlite::Connection;

use super::Stone;

pub const SCHEMA: &str = "";

/// Every message in an allowed channel (bots and DMs already dropped). Checks
/// answers to an open drop.
pub async fn on_message(ctx: &Context, msg: &Message) {}

/// Buttons whose custom_id starts with `dd:stone:`. Returns true if handled.
pub async fn on_component(ctx: &Context, c: &ComponentInteraction) -> bool {
    false
}

/// Called about every 30 s while the event runs: schedules drops, expires
/// them, pays the daily holding score.
pub async fn tick(ctx: &Context, now: i64) {}

/// Who holds each Stone now (None = still unclaimed / in the wild).
pub fn holders(conn: &Connection) -> rusqlite::Result<Vec<(Stone, Option<u64>)>> {
    Ok(Stone::ALL.iter().map(|s| (*s, None)).collect())
}
