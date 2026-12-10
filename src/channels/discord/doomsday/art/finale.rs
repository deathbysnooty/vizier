//! The live score sheet and the season's trophy poster.

use tiny_skia::{LineCap, LineJoin, PathBuilder, Pixmap, Stroke, Transform};

use super::canvas::{
    Canvas, INK, MUTED, PAPER, burst, circle, dots, frame, glow, line, mix, panel, poly, rect, score_label,
    speed_lines,
};
use super::stones::jewel;
use super::{Person, Stone, Team};

const GOLD: [u8; 3] = [255, 197, 89];
const LIGHT_GOLD: [u8; 3] = [255, 232, 166];
const BRONZE: [u8; 3] = [168, 88, 42];
const VIOLET: [u8; 3] = [117, 125, 231];
const PANEL: [u8; 3] = [25, 29, 45];
const WIDTH: u32 = 1200;

pub(super) fn standings(teams: &[(Team, i64)], holders: &[(Stone, Option<Person>)]) -> Option<Vec<u8>> {
    let mut card = Canvas::new(WIDTH, 1200, VIOLET)?;
    let team_scores = sorted_scores(teams);
    let lead = team_scores[0].1.max(1) as f32;

    speed_lines(&mut card.px, (894.0, 148.0), mix(INK, VIOLET, 0.42));
    for (i, stone) in Stone::ALL.into_iter().enumerate() {
        let x = 913.0 + (i % 3) as f32 * 72.0;
        let y = 94.0 + (i / 3) as f32 * 68.0 - (i % 3) as f32 * 12.0;
        jewel(&mut card.px, stone, (x, y), 15.0);
    }
    card.text("DOOMSDAY", 76.0, 106.0, 590.0, 35.0, LIGHT_GOLD);
    card.title("STANDINGS", 70.0, 202.0, 774.0, 111.0, VIOLET);

    for (index, &(team, score)) in team_scores.iter().enumerate() {
        let y = 248.0 + index as f32 * 94.0;
        let accent = team.rgb();
        let leading = index == 0 && score > team_scores[1].1;
        let rank = team_scores.partition_point(|&(_, total)| total > score) + 1;
        let row = mix(PANEL, accent, if leading { 0.22 } else { 0.09 });
        panel(&mut card.px, 70.0, y, 1060.0, 81.0, row);
        if leading {
            burst(&mut card.px, 140.0, y + 40.0, 65.0, 44.0, GOLD);
        } else {
            poly(
                &mut card.px,
                &[(93.0, y + 13.0), (182.0, y + 13.0), (166.0, y + 66.0), (93.0, y + 66.0)],
                INK,
                3.0,
            );
        }
        let rank_color = if leading { INK } else { PAPER };
        card.center(&format!("#{rank}"), 137.0, y + 53.0, 85.0, 35.0, rank_color);
        card.text(team.name(), 222.0, y + 50.0, 520.0, 41.0, PAPER);
        card.right(&score_label(score), 1086.0, y + 55.0, 300.0, 46.0, PAPER);
        rect(&mut card.px, 224.0, y + 61.0, 506.0, 8.0, INK);
        let fraction = (score as f32 / lead).clamp(0.0, 1.0);
        if fraction > 0.0 {
            rect(&mut card.px, 224.0, y + 61.0, (506.0 * fraction).max(4.0), 8.0, accent);
        }
    }

    section(&mut card, "STONE HOLDERS", 684.0, VIOLET);
    for (index, stone) in Stone::ALL.into_iter().enumerate() {
        let holder = holders
            .iter()
            .find(|(candidate, _)| *candidate == stone)
            .and_then(|(_, person)| person.as_ref());
        let x = 70.0 + (index % 2) as f32 * 536.0;
        let y = 713.0 + (index / 2) as f32 * 136.0;
        stone_slot(&mut card, stone, holder, x, y);
    }
    frame(&mut card.px, VIOLET);
    card.finish()
}

pub(super) fn finale(winner: Team, teams: &[(Team, i64)], titles: &[(String, Person)]) -> Option<Vec<u8>> {
    let accent = winner.rgb();
    let mut card = Canvas::new(WIDTH, 1500, accent)?;

    speed_lines(&mut card.px, (600.0, 295.0), mix(INK, accent, 0.35));
    glow(&mut card.px, 600.0, 277.0, 430.0, GOLD, 128);
    burst(&mut card.px, 600.0, 280.0, 450.0, 167.0, mix(accent, BRONZE, 0.48));
    dots(&mut card.px, 330.0, 202.0, 540.0, 195.0, mix(accent, INK, 0.63));
    confetti(&mut card.px, accent);
    trophy(&mut card.px, accent);
    card.center("DOOMSDAY FINALE", 600.0, 94.0, 970.0, 46.0, PAPER);

    winner_ribbon(&mut card, winner);
    section(&mut card, "TEAM TOTALS", 627.0, accent);

    for (index, (team, score)) in sorted_scores(teams).into_iter().enumerate() {
        let x = 70.0 + (index % 2) as f32 * 536.0;
        let y = 651.0 + (index / 2) as f32 * 101.0;
        let team_color = team.rgb();
        panel(&mut card.px, x, y, 524.0, 88.0, mix(PANEL, team_color, 0.22));
        poly(
            &mut card.px,
            &[
                (x + 4.0, y + 3.0),
                (x + 25.0, y + 3.0),
                (x + 13.0, y + 85.0),
                (x + 4.0, y + 85.0),
            ],
            team_color,
            0.0,
        );
        card.text(team.name(), x + 34.0, y + 55.0, 276.0, 32.0, PAPER);
        card.right(&score_label(score), x + 500.0, y + 57.0, 183.0, 38.0, LIGHT_GOLD);
    }

    section(&mut card, "TITLES", 919.0, GOLD);
    title_roll(&mut card, titles, accent);
    frame(&mut card.px, mix(accent, GOLD, 0.35));
    card.finish()
}

fn sorted_scores(teams: &[(Team, i64)]) -> [(Team, i64); 4] {
    let mut scores = Team::ALL.map(|team| {
        let score = teams
            .iter()
            .find(|(candidate, _)| *candidate == team)
            .map_or(0, |(_, score)| *score);
        (team, score)
    });
    scores.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    scores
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

fn winner_ribbon(card: &mut Canvas, winner: Team) {
    let accent = winner.rgb();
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
    card.center("CHAMPIONS", 600.0, 457.0, 275.0, 30.0, INK);
    card.title_center(&winner.name().to_uppercase(), 599.0, 552.0, 962.0, 104.0, accent);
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
        let color = person.team.map_or(accent, Team::rgb);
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
