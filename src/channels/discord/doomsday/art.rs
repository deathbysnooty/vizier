//! Doomsday's comic panels. Rendering is CPU work and runs on a blocking thread.
//! All cards return PNG bytes, or `None` so the caller can post text alone.

mod canvas;
mod finale;
mod raid;
mod stones;

use tiny_skia::Pixmap;

use self::canvas::{
    Canvas, INK, MUTED, PAPER, Rgb, burst, circle, dots, frame, glow, line, mix, panel, poly, rect, score_label,
    speed_lines,
};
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

/// The draft reveal: the four teams and how many were dealt to each.
pub fn draft_reveal(teams: &[(Team, usize)]) -> Option<Vec<u8>> {
    let accent = [248, 170, 85];
    let mut c = Canvas::new(1200, 900, accent)?;
    speed_lines(&mut c.px, (604.0, 466.0), [48, 54, 82]);
    c.title("THE DRAFT", 54.0, 150.0, 1030.0, 136.0, accent);
    rect(&mut c.px, 58.0, 181.0, 1084.0, 3.0, [90, 94, 119]);
    for (i, team) in Team::ALL.into_iter().enumerate() {
        let count = teams.iter().find(|(t, _)| *t == team).map_or(0, |(_, n)| *n);
        let x = 54.0 + (i % 2) as f32 * 552.0;
        let y = 208.0 + (i / 2) as f32 * 324.0;
        draft_tile(&mut c, x, y, team, count);
    }
    frame(&mut c.px, accent);
    c.finish()
}

fn draft_tile(c: &mut Canvas, x: f32, y: f32, team: Team, count: usize) {
    let accent = team.rgb();
    panel(&mut c.px, x, y, 536.0, 307.0, mix(INK, accent, 0.56));
    let base = [
        (x + 5.0, y + 5.0),
        (x + 339.0, y + 5.0),
        (x + 232.0, y + 302.0),
        (x + 24.0, y + 302.0),
        (x + 5.0, y + 283.0),
    ];
    poly(&mut c.px, &base, mix(INK, accent, 0.28), 0.0);
    dots(&mut c.px, x + 17.0, y + 21.0, 225.0, 215.0, mix(accent, PAPER, 0.45));
    for (offset, thick) in [(0.0, 5.0), (19.0, 3.0), (35.0, 2.0)] {
        line(
            &mut c.px,
            &[(x + 346.0 + offset, y + 8.0), (x + 245.0 + offset, y + 293.0)],
            mix(INK, accent, 0.84),
            thick,
        );
    }
    let cx = x + 392.0;
    let cy = y + 187.0;
    burst(&mut c.px, cx, cy, 128.0, 94.0, mix(accent, PAPER, 0.31));
    c.title_center(&count.to_string(), cx, cy + 24.0, 153.0, 90.0, mix(INK, accent, 0.7));
    c.text("MEMBERS", x + 25.0, y + 269.0, 205.0, 25.0, MUTED);
    c.title(&team.name().to_uppercase(), x + 22.0, y + 77.0, 486.0, 64.0, accent);
}

/// One member's card: team, event score, rank, the Stones they hold.
pub fn member_card(person: &Person, team: Team, score: i64, rank: usize, stones: &[Stone]) -> Option<Vec<u8>> {
    let accent = team.rgb();
    let mut c = Canvas::new(1000, 1000, accent)?;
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
    c.text(
        &team.name().to_uppercase(),
        451.0,
        226.0,
        470.0,
        47.0,
        mix(accent, PAPER, 0.68),
    );
    c.paragraph(&person.name, (427.0, 331.0), 493.0, 46.0, 2, PAPER);

    panel(&mut c.px, 47.0, 520.0, 904.0, 204.0, [22, 27, 44]);
    line(
        &mut c.px,
        &[(500.0, 535.0), (462.0, 707.0)],
        mix(INK, accent, 0.77),
        4.0,
    );
    c.text("EVENT SCORE", 78.0, 569.0, 360.0, 28.0, MUTED);
    c.title(&score_label(score), 79.0, 677.0, 363.0, 100.0, accent);
    c.text("EVENT RANK", 532.0, 569.0, 370.0, 28.0, MUTED);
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

/// Standings: team totals and who holds each Stone.
pub fn standings(teams: &[(Team, i64)], holders: &[(Stone, Option<Person>)]) -> Option<Vec<u8>> {
    finale::standings(teams, holders)
}

/// The finale: the winning team, the totals and the titles.
pub fn finale(winner: Team, teams: &[(Team, i64)], titles: &[(String, Person)]) -> Option<Vec<u8>> {
    finale::finale(winner, teams, titles)
}

#[cfg(test)]
mod tests;
