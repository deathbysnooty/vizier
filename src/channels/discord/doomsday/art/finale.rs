//! The live score sheet and the season's trophy poster.

use tiny_skia::{LineCap, LineJoin, PathBuilder, Pixmap, Stroke, Transform};

use super::canvas::{
    Canvas, INK, MUTED, PAPER, Rgb, burst, circle, dots, frame, glow, line, mix, panel, poly, rect, score_label,
    speed_lines,
};
use super::stones::jewel;
use super::{Person, SquadBadge, Stone};

const GOLD: [u8; 3] = [255, 197, 89];
const LIGHT_GOLD: [u8; 3] = [255, 232, 166];
const BRONZE: [u8; 3] = [168, 88, 42];
const VIOLET: [u8; 3] = [117, 125, 231];
const PANEL: [u8; 3] = [25, 29, 45];
const WIDTH: u32 = 1200;

pub(super) fn standings(
    solo: &[(Person, i64)],
    squads: Option<&[(SquadBadge, i64)]>,
    holders: &[(Stone, Option<Person>)],
) -> Option<Vec<u8>> {
    const SHOW: usize = 4;
    let solo_rows = solo.len().clamp(1, SHOW) as u32;
    let squad_header = 336 + solo_rows * 88;
    let stone_header = squad_header + squads.map_or(0, |squads| {
        let rows = squads.len().min(SHOW).div_ceil(2).max(1) as u32;
        73 + rows * 88
    });
    let mut card = Canvas::new(WIDTH, stone_header + 470, VIOLET)?;

    speed_lines(&mut card.px, (894.0, 148.0), mix(INK, VIOLET, 0.42));
    for (i, stone) in Stone::ALL.into_iter().enumerate() {
        let x = 913.0 + (i % 3) as f32 * 72.0;
        let y = 94.0 + (i / 3) as f32 * 68.0 - (i % 3) as f32 * 12.0;
        jewel(&mut card.px, stone, (x, y), 15.0);
    }
    card.text("DOOMSDAY", 76.0, 106.0, 590.0, 35.0, LIGHT_GOLD);
    card.title("STANDINGS", 70.0, 202.0, 774.0, 111.0, VIOLET);

    section(&mut card, "SOLO LEADERS", 254.0, VIOLET);
    if solo.is_empty() {
        empty_row(&mut card, "No solo scores yet", (70.0, 281.0), 1060.0);
    }
    for (index, (person, score)) in solo.iter().take(SHOW).enumerate() {
        let y = 281.0 + index as f32 * 88.0;
        let rank = index + 1;
        let rank_colour = if rank == 1 { GOLD } else { VIOLET };
        panel(&mut card.px, 70.0, y, 1060.0, 76.0, mix(PANEL, rank_colour, 0.13));
        if rank == 1 {
            burst(&mut card.px, 135.0, y + 38.0, 58.0, 43.0, GOLD);
        } else {
            poly(
                &mut card.px,
                &[(91.0, y + 11.0), (188.0, y + 11.0), (168.0, y + 65.0), (91.0, y + 65.0)],
                INK,
                3.0,
            );
        }
        let rank_text = if rank == 1 { INK } else { PAPER };
        card.center(&format!("#{rank}"), 135.0, y + 51.0, 77.0, 34.0, rank_text);
        card.avatar(person, 238.0, y + 38.0, 28.0, VIOLET);
        card.text(&person.name, 287.0, y + 51.0, 572.0, 42.0, PAPER);
        card.right(&score_label(*score), 1090.0, y + 52.0, 195.0, 45.0, LIGHT_GOLD);
    }

    if let Some(squads) = squads {
        let squad_header = squad_header as f32;
        section(&mut card, "SQUAD LEADERS", squad_header, GOLD);
        if squads.is_empty() {
            empty_row(&mut card, "No squad scores yet", (70.0, squad_header + 25.0), 1060.0);
        }
        for (index, (squad, score)) in squads.iter().take(SHOW).enumerate() {
            let x = 70.0 + (index % 2) as f32 * 536.0;
            let y = squad_header + 25.0 + (index / 2) as f32 * 88.0;
            let rank = index + 1;
            panel(&mut card.px, x, y, 524.0, 76.0, mix(PANEL, squad.colour, 0.18));
            poly(
                &mut card.px,
                &[
                    (x + 4.0, y + 4.0),
                    (x + 84.0, y + 4.0),
                    (x + 68.0, y + 72.0),
                    (x + 4.0, y + 72.0),
                ],
                mix(squad.colour, PAPER, 0.43),
                0.0,
            );
            card.center(&format!("#{rank}"), x + 39.0, y + 49.0, 65.0, 31.0, INK);
            card.text(&squad.name, x + 96.0, y + 35.0, 405.0, 34.0, PAPER);
            card.text(&score_label(*score), x + 96.0, y + 66.0, 270.0, 29.0, LIGHT_GOLD);
        }
    }

    let stone_header = stone_header as f32;
    section(&mut card, "STONE HOLDERS", stone_header, VIOLET);
    for (index, stone) in Stone::ALL.into_iter().enumerate() {
        let holder = holders
            .iter()
            .find(|(candidate, _)| *candidate == stone)
            .and_then(|(_, person)| person.as_ref());
        let x = 70.0 + (index % 2) as f32 * 536.0;
        let y = stone_header + 26.0 + (index / 2) as f32 * 136.0;
        stone_slot(&mut card, stone, holder, x, y);
    }
    frame(&mut card.px, VIOLET);
    card.finish()
}

fn empty_row(card: &mut Canvas, label: &str, (x, y): (f32, f32), width: f32) {
    panel(&mut card.px, x, y, width, 76.0, PANEL);
    card.text(label, x + 25.0, y + 50.0, width - 50.0, 35.0, MUTED);
}

pub(super) fn finale(
    solo: &[(Person, i64)],
    squads: Option<&[(SquadBadge, i64)]>,
    titles: &[(String, Person)],
) -> Option<Vec<u8>> {
    let winner = solo.first().map(|(person, _)| person);
    let accent = winner.map_or(VIOLET, |person| person.accent(VIOLET));
    let mut card = Canvas::new(WIDTH, 1500, accent)?;

    speed_lines(&mut card.px, (600.0, 295.0), mix(INK, accent, 0.35));
    glow(&mut card.px, 600.0, 277.0, 430.0, GOLD, 128);
    burst(&mut card.px, 600.0, 280.0, 450.0, 167.0, mix(accent, BRONZE, 0.48));
    dots(&mut card.px, 330.0, 202.0, 540.0, 195.0, mix(accent, INK, 0.63));
    confetti(&mut card.px, accent);
    trophy(&mut card.px, accent);
    card.center("DOOMSDAY FINALE", 600.0, 94.0, 970.0, 46.0, PAPER);

    winner_ribbon(&mut card, winner, accent);
    section(&mut card, "FINAL STANDINGS", 627.0, accent);
    let (first_row, width) = if squads.is_some() {
        card.text("SOLO", 74.0, 679.0, 484.0, 33.0, mix(accent, PAPER, 0.65));
        (696.0, 524.0)
    } else {
        (663.0, 1060.0)
    };
    if solo.is_empty() {
        empty_row(&mut card, "No solo scores", (70.0, first_row), width);
    }
    for (index, (person, score)) in solo.iter().take(3).enumerate() {
        let y = first_row + index as f32 * 63.0;
        let rank = index + 1;
        panel(&mut card.px, 70.0, y, width, 57.0, mix(PANEL, accent, 0.16));
        card.center(&format!("#{rank}"), 107.0, y + 40.0, 55.0, 27.0, LIGHT_GOLD);
        card.avatar(person, 164.0, y + 28.0, 20.0, accent);
        card.text(&person.name, 198.0, y + 40.0, width - 287.0, 32.0, PAPER);
        card.right(&score_label(*score), width + 51.0, y + 40.0, 126.0, 32.0, LIGHT_GOLD);
    }
    if let Some(squads) = squads {
        top_squads(&mut card, squads);
    }

    section(&mut card, "TITLES", 919.0, GOLD);
    title_roll(&mut card, titles, accent);
    frame(&mut card.px, mix(accent, GOLD, 0.35));
    card.finish()
}

fn top_squads(card: &mut Canvas, squads: &[(SquadBadge, i64)]) {
    card.text("TOP SQUAD", 610.0, 679.0, 484.0, 33.0, LIGHT_GOLD);
    if let Some((squad, score)) = squads.first() {
        let colour = squad.colour;
        panel(&mut card.px, 606.0, 696.0, 524.0, 85.0, mix(PANEL, colour, 0.25));
        rect(&mut card.px, 610.0, 701.0, 8.0, 76.0, colour);
        card.text(&squad.name, 633.0, 734.0, 470.0, 39.0, PAPER);
        card.text(&score_label(*score), 634.0, 768.0, 306.0, 30.0, LIGHT_GOLD);
        for (index, (squad, score)) in squads.iter().skip(1).take(2).enumerate() {
            let y = 788.0 + index as f32 * 40.0;
            panel(&mut card.px, 606.0, y, 524.0, 35.0, mix(PANEL, squad.colour, 0.16));
            rect(&mut card.px, 610.0, y + 4.0, 5.0, 27.0, squad.colour);
            card.text(&squad.name, 625.0, y + 27.0, 342.0, 27.0, PAPER);
            card.right(&score_label(*score), 1110.0, y + 27.0, 131.0, 29.0, LIGHT_GOLD);
        }
    } else {
        empty_row(card, "No squad scores", (606.0, 696.0), 524.0);
    }
}

fn section(card: &mut Canvas, label: &str, baseline: f32, accent: [u8; 3]) {
    let x = 74.0;
    let y = baseline - 33.0;
    poly(
        &mut card.px,
        &[(x, y), (x + 16.0, y), (x + 7.0, y + 39.0), (x - 9.0, y + 39.0)],
        accent,
        4.0,
    );
    card.text(label, x + 31.0, baseline, 570.0, 42.0, PAPER);
    line(
        &mut card.px,
        &[(520.0, baseline - 12.0), (1126.0, baseline - 12.0)],
        mix(INK, accent, 0.4),
        4.0,
    );
}

fn stone_slot(card: &mut Canvas, stone: Stone, holder: Option<&Person>, x: f32, y: f32) {
    let accent = stone.rgb();
    panel(&mut card.px, x, y, 524.0, 122.0, mix(PANEL, accent, 0.16));
    circle(&mut card.px, x + 58.0, y + 61.0, 45.0, INK);
    jewel(&mut card.px, stone, (x + 58.0, y + 61.0), 30.0);

    card.text(stone.name(), x + 119.0, y + 50.0, 304.0, 36.0, PAPER);
    if let Some(person) = holder {
        card.avatar(person, x + 459.0, y + 61.0, 37.0, accent);
        card.text(&person.name, x + 119.0, y + 91.0, 281.0, 31.0, mix(PAPER, accent, 0.26));
    } else {
        card.text("Unclaimed", x + 119.0, y + 91.0, 340.0, 31.0, MUTED);
    }
}

fn winner_ribbon(card: &mut Canvas, winner: Option<&Person>, accent: Rgb) {
    let ribbon = [
        (64.0, 440.0),
        (1145.0, 431.0),
        (1112.0, 566.0),
        (59.0, 577.0),
        (91.0, 507.0),
    ];
    poly(&mut card.px, &ribbon, mix(PANEL, accent, 0.56), 10.0);
    line(
        &mut card.px,
        &[(104.0, 452.0), (1126.0, 443.0)],
        mix(accent, PAPER, 0.4),
        4.0,
    );
    poly(
        &mut card.px,
        &[(459.0, 422.0), (756.0, 422.0), (739.0, 469.0), (442.0, 469.0)],
        GOLD,
        7.0,
    );
    let (label, name) = winner.map_or(("EVENT CLOSED", "No scores recorded"), |person| {
        ("TOP SOLO PLAYER", person.name.as_str())
    });
    card.center(label, 600.0, 457.0, 275.0, 30.0, INK);
    card.title_center(name, 599.0, 542.0, 944.0, 88.0, accent);
}

fn title_roll(card: &mut Canvas, titles: &[(String, Person)], accent: [u8; 3]) {
    const TOP: f32 = 944.0;
    const HEIGHT: f32 = 475.0;
    panel(&mut card.px, 70.0, TOP, 1060.0, HEIGHT, mix(INK, accent, 0.07));

    if titles.is_empty() {
        spark(&mut card.px, 600.0, 1100.0, 39.0, GOLD);
        card.center("No titles awarded", 600.0, 1211.0, 920.0, 43.0, MUTED);
        return;
    }

    let columns = if titles.len() <= 4 { 1 } else { 2 };
    let overflow = titles.len() > 10;
    let displayed = titles.len().min(if overflow { 9 } else { 10 });
    let rows = (displayed + usize::from(overflow)).div_ceil(columns);
    let cell_width = if columns == 1 { 1008.0 } else { 496.0 };
    let row_step = ((HEIGHT - 34.0) / rows as f32).min(125.0);
    let row_height = row_step - 9.0;
    let first_y = TOP + (HEIGHT - row_step * rows as f32 + 9.0) * 0.5;

    for (index, (label, person)) in titles.iter().take(displayed).enumerate() {
        let x = 96.0 + (index % columns) as f32 * (cell_width + 16.0);
        let y = first_y + (index / columns) as f32 * row_step;
        let color = person.accent(accent);
        panel(&mut card.px, x, y, cell_width, row_height, mix(PANEL, color, 0.16));
        let radius = (row_height * 0.32).min(36.0);
        card.avatar(person, x + 56.0, y + row_height * 0.5, radius, color);
        card.text(
            label,
            x + 112.0,
            y + row_height * 0.43,
            cell_width - 138.0,
            if rows == 5 { 24.0 } else { 32.0 },
            mix(LIGHT_GOLD, color, 0.18),
        );
        card.text(
            &person.name,
            x + 112.0,
            y + row_height * 0.81,
            cell_width - 138.0,
            if rows == 5 { 28.0 } else { 38.0 },
            PAPER,
        );
    }

    if overflow {
        let x = 96.0 + (displayed % columns) as f32 * (cell_width + 16.0);
        let y = first_y + (displayed / columns) as f32 * row_step;
        panel(&mut card.px, x, y, cell_width, row_height, PANEL);
        card.center(
            &format!("+{} more titles", titles.len() - displayed),
            x + cell_width * 0.5,
            y + row_height * 0.62,
            cell_width - 48.0,
            31.0,
            MUTED,
        );
    }
}

fn confetti(px: &mut Pixmap, accent: [u8; 3]) {
    let glints = [
        (333.0, 256.0, 29.0),
        (272.0, 323.0, 13.0),
        (372.0, 363.0, 15.0),
        (829.0, 209.0, 21.0),
        (914.0, 266.0, 16.0),
        (829.0, 356.0, 32.0),
    ];
    for (x, y, radius) in glints {
        spark(px, x, y, radius, LIGHT_GOLD);
    }
    for (i, (x, y)) in [
        (203.0, 249.0),
        (276.0, 191.0),
        (400.0, 177.0),
        (802.0, 389.0),
        (954.0, 208.0),
        (985.0, 320.0),
    ]
    .into_iter()
    .enumerate()
    {
        let dx = if i % 2 == 0 { 10.0 } else { -10.0 };
        poly(
            px,
            &[
                (x, y),
                (x + 15.0, y - 4.0),
                (x + 15.0 + dx, y + 12.0),
                (x + dx, y + 17.0),
            ],
            if i % 2 == 0 { GOLD } else { mix(accent, PAPER, 0.42) },
            3.0,
        );
    }
}

fn spark(px: &mut Pixmap, x: f32, y: f32, r: f32, color: [u8; 3]) {
    poly(
        px,
        &[
            (x, y - r),
            (x + r * 0.21, y - r * 0.19),
            (x + r * 0.84, y),
            (x + r * 0.19, y + r * 0.18),
            (x, y + r),
            (x - r * 0.2, y + r * 0.18),
            (x - r * 0.84, y),
            (x - r * 0.21, y - r * 0.19),
        ],
        color,
        4.0,
    );
}

/// Cast-metal wings, a faceted cup, and a deep plinth seen from slightly above.
fn trophy(px: &mut Pixmap, accent: [u8; 3]) {
    for direction in [-1.0, 1.0] {
        handle(px, direction);
    }

    poly(
        px,
        &[
            (568.0, 306.0),
            (632.0, 306.0),
            (630.0, 355.0),
            (667.0, 388.0),
            (533.0, 388.0),
            (570.0, 355.0),
        ],
        GOLD,
        9.0,
    );
    poly(
        px,
        &[
            (606.0, 321.0),
            (626.0, 321.0),
            (625.0, 356.0),
            (654.0, 383.0),
            (606.0, 383.0),
        ],
        BRONZE,
        0.0,
    );
    line(px, &[(583.0, 344.0), (583.0, 362.0), (557.0, 381.0)], LIGHT_GOLD, 5.0);

    poly(
        px,
        &[
            (478.0, 171.0),
            (722.0, 171.0),
            (712.0, 242.0),
            (675.0, 293.0),
            (623.0, 334.0),
            (577.0, 334.0),
            (525.0, 293.0),
            (489.0, 242.0),
        ],
        GOLD,
        10.0,
    );
    poly(
        px,
        &[
            (606.0, 178.0),
            (718.0, 177.0),
            (707.0, 240.0),
            (672.0, 290.0),
            (621.0, 329.0),
            (600.0, 329.0),
            (625.0, 268.0),
        ],
        [208, 125, 52],
        0.0,
    );
    poly(
        px,
        &[
            (495.0, 180.0),
            (536.0, 180.0),
            (542.0, 234.0),
            (557.0, 278.0),
            (582.0, 320.0),
            (531.0, 289.0),
            (498.0, 240.0),
        ],
        LIGHT_GOLD,
        0.0,
    );
    line(
        px,
        &[(683.0, 200.0), (677.0, 229.0), (664.0, 246.0)],
        [246, 163, 71],
        6.0,
    );

    poly(
        px,
        &[(600.0, 198.0), (639.0, 240.0), (600.0, 294.0), (561.0, 240.0)],
        mix(INK, accent, 0.16),
        6.0,
    );
    poly(
        px,
        &[(600.0, 213.0), (626.0, 242.0), (600.0, 277.0), (574.0, 242.0)],
        accent,
        0.0,
    );
    spark(px, 600.0, 242.0, 22.0, PAPER);

    poly(
        px,
        &[(464.0, 150.0), (734.0, 150.0), (720.0, 183.0), (480.0, 183.0)],
        LIGHT_GOLD,
        9.0,
    );
    line(px, &[(480.0, 162.0), (710.0, 162.0)], PAPER, 5.0);

    poly(
        px,
        &[(546.0, 383.0), (654.0, 383.0), (691.0, 398.0), (509.0, 398.0)],
        LIGHT_GOLD,
        7.0,
    );
    poly(
        px,
        &[(509.0, 397.0), (691.0, 397.0), (685.0, 432.0), (515.0, 432.0)],
        BRONZE,
        8.0,
    );
    rect(px, 555.0, 405.0, 90.0, 16.0, GOLD);
    line(px, &[(566.0, 409.0), (633.0, 409.0)], LIGHT_GOLD, 3.0);
    spark(px, 473.0, 149.0, 24.0, PAPER);
}

fn handle(px: &mut Pixmap, direction: f32) {
    let x = |offset| 600.0 + offset * direction;
    let mut shape = PathBuilder::new();
    shape.move_to(x(111.0), 183.0);
    shape.cubic_to(x(143.0), 152.0, x(202.0), 162.0, x(204.0), 204.0);
    shape.cubic_to(x(207.0), 248.0, x(156.0), 282.0, x(92.0), 285.0);
    let Some(path) = shape.finish() else { return };
    for (color, width) in [(INK, 34.0), (BRONZE, 25.0), (GOLD, 15.0), (LIGHT_GOLD, 5.0)] {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        px.stroke_path(
            &path,
            &crate::channels::discord::awards_card::paint(color, 255),
            &stroke,
            Transform::identity(),
            None,
        );
    }
}
