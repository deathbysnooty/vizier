//! Doomsday's comic panels. Rendering is CPU work and runs on a blocking thread.
//! All cards return PNG bytes, or `None` so the caller can post text alone.

mod canvas;
mod finale;
mod jokers;
mod raid;
mod rules;
mod stones;

use tiny_skia::Pixmap;

use self::canvas::{
    Canvas, INK, MUTED, PAPER, Rgb, burst, circle, dots, frame, glow, line, mix, panel, poly, rect, score_label,
    speed_lines,
};
use super::{Joker, Stone};

/// The squad name and accent colour shown on a card.
#[derive(Clone, Debug)]
pub struct SquadBadge {
    pub name: String,
    pub colour: [u8; 3],
}

/// A person as a card shows them.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub name: String,
    /// Raw avatar image bytes (PNG/JPEG/WebP), if fetched.
    pub avatar: Option<Vec<u8>>,
    pub squad: Option<SquadBadge>,
}

impl Person {
    fn accent(&self, fallback: Rgb) -> Rgb {
        self.squad.as_ref().map_or(fallback, |squad| squad.colour)
    }
}

/// A wide announcement header (event launch, phase changes, release week).
#[allow(dead_code, reason = "Retained art entry point for the event banner and previews")]
pub fn banner(title: &str, subtitle: &str, accent: [u8; 3]) -> Option<Vec<u8>> {
    let mut c = Canvas::new(1200, 500, accent)?;
    speed_lines(&mut c.px, (941.0, 131.0), mix(INK, accent, 0.32));
    portal(&mut c.px, accent);
    skyline(&mut c.px, accent);
    let backdrop = [(34.0, 46.0), (838.0, 46.0), (747.0, 443.0), (34.0, 443.0)];
    poly(
        &mut c.px,
        &backdrop.map(|(x, y)| (x + 7.0, y + 8.0)),
        mix(INK, accent, 0.88),
        7.0,
    );
    poly(&mut c.px, &backdrop, mix(INK, accent, 0.12), 9.0);
    dots(&mut c.px, 49.0, 62.0, 680.0, 320.0, mix(INK, accent, 0.45));
    rect(&mut c.px, 68.0, 92.0, 41.0, 5.0, accent);
    c.text("MLCI  /  DECEMBER EVENT", 126.0, 105.0, 585.0, 27.0, PAPER);
    c.title(title, 64.0, 253.0, 710.0, 112.0, accent);
    line(&mut c.px, &[(69.0, 286.0), (699.0, 286.0)], mix(INK, accent, 0.70), 3.0);
    c.paragraph(subtitle, (70.0, 333.0), 624.0, 39.0, 2, MUTED);
    frame(&mut c.px, accent);
    c.finish()
}

fn portal(px: &mut Pixmap, accent: Rgb) {
    const CENTER: (f32, f32) = (978.0, 215.0);
    let lit = mix(accent, PAPER, 0.42);
    glow(px, CENTER.0, CENTER.1, 295.0, accent, 210);
    glow(px, 1049.0, 104.0, 147.0, lit, 184);
    circle(px, CENTER.0, CENTER.1, 139.0, INK);
    circle(px, CENTER.0, CENTER.1, 130.0, lit);
    circle(px, CENTER.0 - 7.0, CENTER.1 + 8.0, 119.0, mix(INK, accent, 0.17));
    let rim: [(f32, f32); 18] = std::array::from_fn(|idx| {
        let angle = (idx as f32 / 17.0) * 2.48 - 1.75;
        (CENTER.0 + 147.0 * angle.cos(), CENTER.1 + 147.0 * angle.sin())
    });
    line(px, &rim, lit, 3.0);
    let slash = [(724.0, 328.0), (1184.0, 124.0), (1199.0, 131.0), (775.0, 334.0)];
    poly(px, &slash, mix(INK, accent, 0.75), 5.0);
    line(px, &[(801.0, 310.0), (1186.0, 134.0)], lit, 3.0);
    for (x, y, r) in [(1036.0, 100.0, 28.0), (1120.0, 274.0, 12.0), (865.0, 78.0, 11.0)] {
        spark(px, x, y, r, lit);
    }
}

fn sky_building(px: &mut Pixmap, left: f32, top: f32, width: f32, accent: Rgb) {
    let height = 500.0 - top;
    rect(px, left, top, width, height, mix(INK, accent, 0.20));
    rect(px, left + 4.0, top + 5.0, width - 4.0, height, INK);
    for row in 0..(height / 17.0) as u32 {
        for col in 0..((width - 16.0) / 14.0) as u32 {
            if (row + col * 3) % 4 < 2 {
                rect(
                    px,
                    left + 10.0 + col as f32 * 14.0,
                    top + 12.0 + row as f32 * 17.0,
                    4.0,
                    7.0,
                    mix(INK, accent, 0.58),
                );
            }
        }
    }
}

fn skyline(px: &mut Pixmap, accent: Rgb) {
    for (x, y, w) in [
        (756.0, 383.0, 68.0),
        (815.0, 409.0, 61.0),
        (872.0, 366.0, 62.0),
        (926.0, 385.0, 73.0),
        (994.0, 417.0, 55.0),
        (1044.0, 346.0, 87.0),
        (1127.0, 394.0, 74.0),
    ] {
        sky_building(px, x, y, w, accent);
    }
    line(px, &[(1063.0, 344.0), (1063.0, 322.0)], INK, 5.0);
    circle(px, 1063.0, 320.0, 3.0, mix(accent, PAPER, 0.30));
}

fn spark(px: &mut Pixmap, x: f32, y: f32, r: f32, accent: Rgb) {
    let b = r * 0.17;
    poly(
        px,
        &[
            (x - r, y),
            (x - b, y - b),
            (x, y - r),
            (x + b, y - b),
            (x + r, y),
            (x + b, y + b),
            (x, y + r),
            (x - b, y + b),
        ],
        accent,
        0.0,
    );
}

/// The announcement when players can start forming squads.
#[allow(dead_code, reason = "Retained art entry point for the standalone announcement and previews")]
pub fn squads_open(max_size: usize) -> Option<Vec<u8>> {
    let accent = [255, 185, 97];
    let mut c = Canvas::new(1200, 690, accent)?;
    speed_lines(&mut c.px, (925.0, 270.0), mix(INK, accent, 0.37));
    glow(&mut c.px, 932.0, 258.0, 336.0, accent, 168);
    let card = [(40.0, 58.0), (731.0, 58.0), (656.0, 515.0), (40.0, 515.0)];
    poly(&mut c.px, &card.map(|(x, y)| (x + 12.0, y + 10.0)), accent, 6.0);
    poly(&mut c.px, &card, mix(INK, accent, 0.11), 8.0);
    dots(&mut c.px, 52.0, 70.0, 568.0, 407.0, mix(INK, accent, 0.37));
    c.text("DOOMSDAY", 75.0, 136.0, 512.0, 32.0, mix(accent, PAPER, 0.55));
    c.title("SQUADS", 70.0, 262.0, 573.0, 125.0, accent);
    c.title("ARE OPEN", 69.0, 380.0, 567.0, 111.0, accent);
    c.text("Make a squad. Invite friends.", 75.0, 455.0, 552.0, 36.0, PAPER);

    let (x, y) = (917.0, 291.0);
    burst(&mut c.px, x, y, 217.0, 190.0, mix(accent, PAPER, 0.42));
    c.center("UP TO", x, y - 59.0, 264.0, 37.0, INK);
    c.title_center(&max_size.to_string(), x, y + 63.0, 226.0, 146.0, accent);
    c.center("MEMBERS", x, y + 103.0, 286.0, 39.0, INK);
    for (x, y, r) in [(1056.0, 94.0, 31.0), (1103.0, 459.0, 24.0), (719.0, 470.0, 22.0)] {
        spark(&mut c.px, x, y, r, mix(accent, PAPER, 0.64));
    }
    panel(&mut c.px, 40.0, 563.0, 1120.0, 79.0, mix(INK, accent, 0.15));
    c.center("Hit Doom together for a combo", 600.0, 615.0, 1046.0, 42.0, PAPER);
    frame(&mut c.px, accent);
    c.finish()
}

/// A member's card with their squad, personal rank, and Stones.
#[allow(dead_code, reason = "Retained art entry point for callers without inventory")]
pub fn member_card(person: &Person, score: i64, rank: usize, stones: &[Stone]) -> Option<Vec<u8>> {
    member_inventory(person, score, rank, stones, &[], false)
}

pub(super) fn member_inventory(
    person: &Person,
    score: i64,
    rank: usize,
    stones: &[Stone],
    jokers: &[Joker],
    snapped: bool,
) -> Option<Vec<u8>> {
    let accent = person.accent([164, 142, 255]);
    let height = if jokers.is_empty() { 1000 } else { 1144 };
    let mut c = Canvas::new(1000, height, accent)?;
    speed_lines(&mut c.px, (274.0, 348.0), mix(INK, accent, 0.37));
    glow(&mut c.px, 246.0, 348.0, 304.0, accent, 140);
    c.title("PLAYER CARD", 53.0, 132.0, 870.0, 117.0, accent);
    let portrait_panel = [(47.0, 160.0), (450.0, 160.0), (391.0, 497.0), (47.0, 497.0)];
    poly(&mut c.px, &portrait_panel, mix(INK, accent, 0.45), 6.0);
    dots(&mut c.px, 58.0, 174.0, 304.0, 309.0, mix(accent, PAPER, 0.39));
    for (x, y, radius) in [(98.0, 214.0, 23.0), (374.0, 425.0, 20.0), (357.0, 206.0, 16.0)] {
        spark(&mut c.px, x, y, radius, mix(accent, PAPER, 0.60));
    }
    c.avatar(person, 238.0, 329.0, 135.0, accent);
    let badge = [
        (401.0, 248.0),
        (948.0, 248.0),
        (948.0, 427.0),
        (924.0, 451.0),
        (365.0, 451.0),
    ];
    poly(&mut c.px, &badge, mix(INK, accent, 0.18), 6.0);
    let badge_label = person.squad.as_ref().map_or("PLAYING SOLO", |_| "SQUAD");
    c.text(badge_label, 446.0, 224.0, 482.0, 32.0, mix(accent, PAPER, 0.60));
    let name_baseline = if person.squad.is_some() { 315.0 } else { 352.0 };
    c.paragraph(&person.name, (427.0, name_baseline), 493.0, 46.0, 2, PAPER);
    if let Some(squad) = &person.squad {
        c.text(&squad.name, 418.0, 426.0, 495.0, 36.0, mix(accent, PAPER, 0.60));
    }

    if snapped {
        let gold = [255, 201, 100];
        panel(&mut c.px, 415.0, 462.0, 258.0, 45.0, gold);
        spark(&mut c.px, 452.0, 484.0, 13.0, INK);
        c.text("SNAPPER", 477.0, 495.0, 167.0, 29.0, INK);
    }

    panel(&mut c.px, 47.0, 520.0, 904.0, 204.0, [22, 27, 44]);
    line(
        &mut c.px,
        &[(500.0, 535.0), (462.0, 707.0)],
        mix(INK, accent, 0.77),
        4.0,
    );
    c.text("EVENT SCORE", 78.0, 569.0, 360.0, 28.0, MUTED);
    c.title(&score_label(score), 79.0, 677.0, 363.0, 100.0, accent);
    c.text("SOLO RANK", 532.0, 569.0, 370.0, 28.0, MUTED);
    burst(&mut c.px, 735.0, 646.0, 200.0, 61.0, mix(accent, PAPER, 0.25));
    let place = if rank == 0 {
        "UNRANKED".to_string()
    } else {
        format!("#{rank}")
    };
    c.title_center(&place, 735.0, 675.0, 298.0, 82.0, mix(INK, accent, 0.71));

    panel(&mut c.px, 47.0, 751.0, 904.0, 194.0, [22, 27, 44]);
    c.text("STONES HELD", 75.0, 802.0, 590.0, 32.0, PAPER);
    let count = Stone::ALL.iter().filter(|s| stones.contains(s)).count();
    c.right(
        &format!("{count} / 6"),
        919.0,
        803.0,
        178.0,
        36.0,
        mix(accent, PAPER, 0.65),
    );
    for (index, stone) in Stone::ALL.into_iter().enumerate() {
        let x = 129.0 + index as f32 * 148.0;
        let y = 875.0;
        circle(&mut c.px, x, y, 42.0, mix(INK, MUTED, 0.34));
        circle(&mut c.px, x, y, 38.0, INK);
        if stones.contains(&stone) {
            stones::jewel(&mut c.px, stone, (x, y), 29.0);
        } else {
            line(
                &mut c.px,
                &[
                    (x - 14.0, y),
                    (x, y - 18.0),
                    (x + 14.0, y),
                    (x, y + 18.0),
                    (x - 14.0, y),
                ],
                mix(INK, MUTED, 0.36),
                3.0,
            );
        }
    }
    if !jokers.is_empty() {
        panel(&mut c.px, 47.0, 969.0, 904.0, 121.0, [22, 27, 44]);
        c.text("JOKERS HELD", 75.0, 1007.0, 600.0, 28.0, PAPER);
        for (index, &joker) in jokers.iter().take(3).enumerate() {
            let x = 75.0 + index as f32 * 284.0;
            let color = mix(jokers::accent(joker), PAPER, 0.28);
            panel(&mut c.px, x, 1018.0, 274.0, 54.0, mix(INK, color, 0.19));
            rect(&mut c.px, x + 4.0, 1024.0, 5.0, 42.0, color);
            c.text(joker.name(), x + 15.0, 1054.0, 250.0, 24.0, color);
        }
    }
    frame(&mut c.px, accent);
    c.finish()
}

/// A Stone has dropped: its riddle and how long is left.
pub fn stone_drop(stone: Stone, riddle: &str, seconds_left: i64) -> Option<Vec<u8>> {
    stones::stone_drop(stone, riddle, seconds_left)
}

/// Someone answered first and claimed the Stone.
pub fn stone_claimed(stone: Stone, winner: &Person) -> Option<Vec<u8>> {
    stones::stone_claimed(stone, winner)
}

/// A Stone Clash: `challenger` tries to win `stone` off `holder`.
pub fn stone_clash(stone: Stone, challenger: &Person, holder: &Person) -> Option<Vec<u8>> {
    stones::stone_clash(stone, challenger, holder)
}

/// Doom's raid card: his health bar, time left, the top hitters so far.
pub fn raid(hp: i64, max_hp: i64, ends_label: &str, top: &[(Person, i64)], final_battle: bool) -> Option<Vec<u8>> {
    raid::raid(hp, max_hp, ends_label, top, final_battle)
}

/// How a raid ended. `taken` is the channel Doom took when the server lost.
pub fn raid_result(won: bool, damage: i64, top: &[(Person, i64)], taken: Option<&str>) -> Option<Vec<u8>> {
    raid::raid_result(won, damage, top, taken)
}

/// Doom has taken a channel.
pub fn takeover(channel: &str) -> Option<Vec<u8>> {
    raid::takeover(channel)
}

/// The Spoiler Shield caught something.
pub fn spoiler_notice(person: &Person) -> Option<Vec<u8>> {
    let red = [235, 67, 60];
    let hazard = [255, 184, 77];
    let mut c = Canvas::new(1000, 400, red)?;
    glow(&mut c.px, 631.0, 100.0, 558.0, red, 145);
    speed_lines(&mut c.px, (502.0, 188.0), [105, 39, 56]);
    c.text("SPOILER SHIELD", 63.0, 87.0, 540.0, 38.0, PAPER);
    let tape = [(29.0, 141.0), (970.0, 109.0), (970.0, 241.0), (29.0, 273.0)];
    poly(&mut c.px, &tape.map(|(x, y)| (x + 5.0, y + 10.0)), [93, 19, 28], 6.0);
    poly(&mut c.px, &tape, INK, 7.0);
    for (left_y, right_y) in [(141.0, 109.0), (273.0, 241.0)] {
        line(&mut c.px, &[(31.0, left_y), (968.0, right_y)], hazard, 5.0);
    }
    for x in [68.0, 119.0, 170.0, 815.0, 866.0, 917.0] {
        let top = 141.0 - (x - 29.0) * 32.0 / 941.0;
        poly(
            &mut c.px,
            &[
                (x, top + 2.0),
                (x + 21.0, top + 2.0),
                (x - 17.0, top + 132.0),
                (x - 38.0, top + 132.0),
            ],
            hazard,
            0.0,
        );
    }
    c.title_center("SPOILER!", 504.0, 233.0, 521.0, 117.0, red);
    c.avatar(person, 96.0, 323.0, 35.0, red);
    c.text("MESSAGE HIDDEN", 157.0, 317.0, 748.0, 28.0, mix(red, PAPER, 0.64));
    c.text(&person.name, 157.0, 355.0, 765.0, 35.0, PAPER);
    frame(&mut c.px, red);
    c.finish()
}

/// Live solo and squad standings, in score order, and all six Stone holders.
pub fn standings(
    solo: &[(Person, i64)],
    squads: &[(SquadBadge, i64)],
    holders: &[(Stone, Option<Person>)],
) -> Option<Vec<u8>> {
    finale::standings(solo, super::squads_enabled().then_some(squads), holders)
}

/// The finale's solo and squad leaders, in score order, and individual titles.
pub fn finale(solo: &[(Person, i64)], squads: &[(SquadBadge, i64)], titles: &[(String, Person)]) -> Option<Vec<u8>> {
    finale::finale(solo, super::squads_enabled().then_some(squads), titles)
}

#[cfg(test)]
mod tests;

// --- added for the caps / Snap / mystery cards round (signatures are the contract) ---

pub const RULE_PAGES: usize = 6;

/// Rule card `page` (1..=RULE_PAGES) of the "How to play" series.
pub fn rules(page: usize) -> Option<Vec<u8>> {
    rules::rules(page, super::squads_enabled())
}

/// A face-down mystery card drop: the card back with a big "?".
pub fn card_back(seconds_left: i64) -> Option<Vec<u8>> {
    jokers::card_back(seconds_left)
}

/// The flip: `who` grabbed it and this is what it was.
pub fn card_reveal(card: super::Joker, who: &Person) -> Option<Vec<u8>> {
    jokers::card_reveal(card, who)
}

/// The Snap: `who` holds all six Stones.
pub fn snap(who: &Person) -> Option<Vec<u8>> {
    jokers::snap(who)
}
