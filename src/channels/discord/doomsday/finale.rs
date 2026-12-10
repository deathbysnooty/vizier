//! 31 Dec: the countdown, the results and the titles at midnight IST.
//! OWNER: the stats agent. Keep these signatures (entry.rs calls them).
#![allow(unused_variables)]

use serenity::all::Context;
use rusqlite::Connection;

pub const SCHEMA: &str = "";

/// Called about every 30 s: posts the countdown and, once, the results at
/// `ends_at`.
pub async fn tick(ctx: &Context, now: i64) {}

/// The titles as they stand: (title, member). Used by the results and the page.
pub fn titles(conn: &Connection) -> rusqlite::Result<Vec<(String, u64)>> {
    Ok(Vec::new())
}
