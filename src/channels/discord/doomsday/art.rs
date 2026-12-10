//! Every image the Doomsday event posts. OWNER: the art agent.
//!
//! THE SIGNATURES BELOW ARE THE CONTRACT: other parts call them while the art is
//! still being painted, so keep every name, argument and return type. Bodies are
//! placeholders (a flat card) until the art agent replaces them.
//!
//! Drawing is CPU work: callers run these on a blocking thread
//! (`tokio::task::spawn_blocking`). All return a PNG, or `None` if drawing failed
//! (callers then post text only).

use tiny_skia::{Color, Pixmap};

use super::{Stone, Team};

/// A person as a card shows them.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub name: String,
    /// Raw avatar image bytes (PNG/JPEG/WebP), if fetched.
    pub avatar: Option<Vec<u8>>,
    pub team: Option<Team>,
}

/// A wide announcement header (event launch, phase changes, release week).
pub fn banner(title: &str, subtitle: &str, accent: [u8; 3]) -> Option<Vec<u8>> {
    let _ = (title, subtitle);
    flat(1200, 500, accent)
}

/// The draft reveal: the four teams and how many were dealt to each.
pub fn draft_reveal(teams: &[(Team, usize)]) -> Option<Vec<u8>> {
    let _ = teams;
    flat(1200, 900, [20, 20, 30])
}

/// One member's card: team, event score, rank, the Stones they hold.
pub fn member_card(person: &Person, team: Team, score: i64, rank: usize, stones: &[Stone]) -> Option<Vec<u8>> {
    let _ = (person, score, rank, stones);
    flat(1000, 1000, team.rgb())
}

/// A Stone has dropped: its riddle and how long is left.
pub fn stone_drop(stone: Stone, riddle: &str, seconds_left: i64) -> Option<Vec<u8>> {
    let _ = (riddle, seconds_left);
    flat(1200, 700, stone.rgb())
}

/// Someone answered first and claimed the Stone.
pub fn stone_claimed(stone: Stone, winner: &Person) -> Option<Vec<u8>> {
    let _ = winner;
    flat(1200, 700, stone.rgb())
}

/// A Stone Clash: `challenger` tries to win `stone` off `holder`.
pub fn stone_clash(stone: Stone, challenger: &Person, holder: &Person) -> Option<Vec<u8>> {
    let _ = (challenger, holder);
    flat(1200, 700, stone.rgb())
}

/// Doom's raid card: his health bar, time left, the top hitters so far.
pub fn raid(hp: i64, max_hp: i64, ends_label: &str, top: &[(Person, i64)], final_battle: bool) -> Option<Vec<u8>> {
    let _ = (hp, max_hp, ends_label, top, final_battle);
    flat(1200, 900, [30, 70, 40])
}

/// How a raid ended. `taken` is the channel Doom took when the server lost.
pub fn raid_result(won: bool, damage: i64, top: &[(Person, i64)], taken: Option<&str>) -> Option<Vec<u8>> {
    let _ = (damage, top, taken);
    flat(1200, 900, if won { [40, 120, 60] } else { [120, 30, 30] })
}

/// Doom has taken a channel.
pub fn takeover(channel: &str) -> Option<Vec<u8>> {
    let _ = channel;
    flat(1200, 500, [30, 70, 40])
}

/// The Spoiler Shield caught something.
pub fn spoiler_notice(person: &Person) -> Option<Vec<u8>> {
    let _ = person;
    flat(1000, 400, [200, 40, 40])
}

/// Standings: team totals and who holds each Stone.
pub fn standings(teams: &[(Team, i64)], holders: &[(Stone, Option<Person>)]) -> Option<Vec<u8>> {
    let _ = (teams, holders);
    flat(1200, 1200, [20, 20, 30])
}

/// The finale: the winning team, the totals and the titles.
pub fn finale(winner: Team, teams: &[(Team, i64)], titles: &[(String, Person)]) -> Option<Vec<u8>> {
    let _ = (teams, titles);
    flat(1200, 1500, winner.rgb())
}

fn flat(w: u32, h: u32, rgb: [u8; 3]) -> Option<Vec<u8>> {
    let mut px = Pixmap::new(w, h)?;
    px.fill(Color::from_rgba8(rgb[0], rgb[1], rgb[2], 255));
    px.encode_png().ok()
}
