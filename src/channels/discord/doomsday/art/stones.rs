//! Stone drops, claims, and clashes share the same faceted jewel art.

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, PathBuilder, Pixmap, Point, SpreadMode, Stroke, Transform,
};

use super::canvas::{Canvas, INK, PAPER, Rgb, circle, frame, glow, line, mix, panel, poly};
use super::{Person, Stone};

const W: u32 = 1200;
const H: u32 = 700;
type Facet<'a> = (&'a [(f32, f32)], Rgb);

pub(super) fn stone_drop(stone: Stone, riddle: &str, seconds_left: i64) -> Option<Vec<u8>> {
    let accent = stone.rgb();
    let light = mix(accent, PAPER, 0.65);
    let mut card = Canvas::new(W, H, accent)?;
    let px = &mut card.px;
    stone_backdrop(px, (267.0, 388.0), 160.0, accent);
    jewel(px, stone, (267.0, 388.0), 137.0);

    // The paper riddle panel reads like a narrator box over the artwork.
    let caption = [
        (500.0, 217.0),
        (1130.0, 217.0),
        (1130.0, 549.0),
        (1105.0, 574.0),
        (475.0, 574.0),
        (475.0, 242.0),
    ];
    let shadow = caption.map(|(x, y)| (x + 8.0, y + 8.0));
    poly(px, &shadow, mix(accent, INK, 0.28), 0.0);
    poly(px, &caption, PAPER, 8.0);
    line(px, &[(503.0, 280.0), (1101.0, 280.0)], INK, 4.0);
    poly(px, &[(1085.0, 219.0), (1128.0, 219.0), (1128.0, 262.0)], accent, 0.0);

    let remaining = seconds_left.max(0);
    let clock = format!("{:02}:{:02}", remaining / 60, remaining % 60);
    let clock_burst = [
        (920.0, 596.0),
        (933.0, 578.0),
        (968.0, 586.0),
        (1000.0, 573.0),
        (1030.0, 585.0),
        (1077.0, 574.0),
        (1091.0, 591.0),
        (1117.0, 591.0),
        (1107.0, 614.0),
        (1126.0, 639.0),
        (1097.0, 644.0),
        (1082.0, 668.0),
        (1042.0, 655.0),
        (1008.0, 668.0),
        (979.0, 656.0),
        (937.0, 667.0),
        (930.0, 647.0),
        (904.0, 641.0),
        (921.0, 621.0),
        (907.0, 604.0),
    ];
    poly(px, &clock_burst, light, 6.0);
    frame(px, accent);

    card.text("STONE DROP", 64.0, 83.0, 340.0, 28.0, light);
    card.title(&stone.name().to_uppercase(), 61.0, 171.0, 1050.0, 91.0, accent);
    card.text("THE RIDDLE", 503.0, 263.0, 550.0, 27.0, INK);
    card.paragraph(riddle, (503.0, 331.0), 594.0, 39.0, 5, INK);
    card.text("Answer in chat", 475.0, 637.0, 386.0, 37.0, PAPER);
    card.center(&clock, 1014.0, 638.0, 172.0, 51.0, INK);
    card.finish()
}

pub(super) fn stone_claimed(stone: Stone, winner: &Person) -> Option<Vec<u8>> {
    let accent = stone.rgb();
    let light = mix(accent, PAPER, 0.67);
    let mut card = Canvas::new(W, H, accent)?;
    let px = &mut card.px;
    let left = winner.accent(accent);
    let slash = [
        (540.0, 581.0),
        (757.0, 188.0),
        (1157.0, 188.0),
        (1157.0, 504.0),
        (982.0, 581.0),
    ];
    poly(px, &slash, mix(accent, INK, 0.82), 7.0);
    line(px, &[(564.0, 567.0), (772.0, 191.0)], mix(accent, INK, 0.30), 5.0);
    line(px, &[(584.0, 577.0), (793.0, 197.0)], mix(accent, INK, 0.58), 3.0);
    stone_backdrop(px, (876.0, 374.0), 150.0, accent);
    jewel(px, stone, (876.0, 374.0), 121.0);
    stone_rays(px, (323.0, 377.0), 135.0, left);
    frame(px, accent);

    card.text("DOOMSDAY", 64.0, 83.0, 380.0, 28.0, light);
    card.title("STONE CLAIMED", 61.0, 171.0, 1050.0, 92.0, accent);
    card.avatar(winner, 323.0, 377.0, 111.0, accent);
    nameplate(&mut card, winner, 323.0, 525.0, 495.0, "CLAIMED BY", accent);
    card.center(stone.name(), 877.0, 624.0, 470.0, 52.0, PAPER);
    card.finish()
}

pub(super) fn stone_clash(stone: Stone, challenger: &Person, holder: &Person) -> Option<Vec<u8>> {
    let accent = stone.rgb();
    let light = mix(accent, PAPER, 0.65);
    let mut card = Canvas::new(W, H, accent)?;
    let left = challenger.accent(accent);
    let right = holder.accent(accent);
    let px = &mut card.px;
    let left_field = [
        (42.0, 208.0),
        (500.0, 208.0),
        (437.0, 306.0),
        (490.0, 306.0),
        (420.0, 397.0),
        (450.0, 397.0),
        (375.0, 505.0),
        (42.0, 505.0),
    ];
    let right_field = left_field.map(|(x, y)| (1200.0 - x, y));
    poly(px, &left_field, mix(left, INK, 0.80), 6.0);
    poly(px, &right_field, mix(right, INK, 0.80), 6.0);
    stone_rays(px, (260.0, 357.0), 128.0, left);
    stone_rays(px, (940.0, 357.0), 128.0, right);
    stone_backdrop(px, (600.0, 359.0), 113.0, accent);
    jewel(px, stone, (600.0, 359.0), 93.0);
    let versus_burst = [
        (555.0, 457.0),
        (582.0, 469.0),
        (599.0, 451.0),
        (615.0, 469.0),
        (647.0, 455.0),
        (641.0, 481.0),
        (664.0, 492.0),
        (643.0, 508.0),
        (647.0, 532.0),
        (619.0, 523.0),
        (600.0, 541.0),
        (585.0, 526.0),
        (556.0, 535.0),
        (561.0, 510.0),
        (537.0, 496.0),
        (559.0, 483.0),
    ];
    poly(px, &versus_burst, light, 6.0);
    frame(px, accent);

    card.text(stone.name(), 64.0, 83.0, 460.0, 30.0, light);
    card.title("STONE CLASH", 61.0, 171.0, 1050.0, 92.0, accent);
    card.avatar(challenger, 260.0, 357.0, 100.0, accent);
    card.avatar(holder, 940.0, 357.0, 100.0, accent);
    card.center("VS", 600.0, 511.0, 75.0, 46.0, INK);
    nameplate(&mut card, challenger, 278.0, 536.0, 426.0, "CHALLENGER", accent);
    nameplate(&mut card, holder, 922.0, 536.0, 426.0, "HOLDER", accent);
    card.finish()
}

fn nameplate(card: &mut Canvas, person: &Person, cx: f32, y: f32, width: f32, label: &str, fallback: [u8; 3]) {
    let colour = person.accent(fallback);
    let accent = mix(colour, PAPER, 0.62);
    let x = cx - width / 2.0;
    panel(&mut card.px, x, y, width, 112.0, mix(colour, INK, 0.60));
    let chip = [
        (x + 24.0, y - 17.0),
        (x + 254.0, y - 17.0),
        (x + 236.0, y + 23.0),
        (x + 24.0, y + 23.0),
    ];
    poly(&mut card.px, &chip, accent, 6.0);
    card.text(label, x + 37.0, y + 13.0, 198.0, 25.0, INK);
    let name = if person.name.trim().is_empty() {
        "Unknown player"
    } else {
        &person.name
    };
    if let Some(squad) = &person.squad {
        card.text(name, x + 24.0, y + 66.0, width - 48.0, 43.0, PAPER);
        card.text(&squad.name, x + 26.0, y + 97.0, width - 52.0, 29.0, accent);
    } else {
        card.text(name, x + 24.0, y + 80.0, width - 48.0, 43.0, PAPER);
    }
}

fn stone_backdrop(px: &mut Pixmap, center: (f32, f32), radius: f32, rgb: [u8; 3]) {
    let (cx, cy) = center;
    glow(px, cx, cy, radius * 1.6, rgb, 190);
    stone_rays(px, center, radius, rgb);
    let dark = mix(rgb, INK, 0.52);
    let light = mix(rgb, PAPER, 0.42);
    for (i, scale) in [1.0, 1.19].into_iter().enumerate() {
        for j in 0..36 {
            let angle = (j as f32 + 0.5 * i as f32) * std::f32::consts::TAU / 36.0;
            let d = radius * scale;
            let len = if i == 1 && j % 3 == 0 { 11.0 } else { 4.0 };
            let (sin, cos) = angle.sin_cos();
            let start = (cx + d * cos, cy + d * sin);
            let end = (cx + (d + len) * cos, cy + (d + len) * sin);
            line(px, &[start, end], if i == 0 { light } else { dark }, 3.0);
        }
    }
    for (dx, dy, scale) in [(-0.76, -0.48, 0.115), (0.88, 0.44, 0.095), (0.48, -0.73, 0.055)] {
        twinkle(px, (cx + dx * radius, cy + dy * radius), scale * radius, light);
    }
}

fn stone_rays(px: &mut Pixmap, center: (f32, f32), radius: f32, rgb: [u8; 3]) {
    let (cx, cy) = center;
    for i in 0..18 {
        let angle = (i * 29 % 18) as f32 * std::f32::consts::TAU / 18.0;
        let (sin, cos) = angle.sin_cos();
        let start = radius * (0.77 + (i * 17 % 4) as f32 * 0.10);
        let end = start + radius * (0.18 + (i * 13 % 6) as f32 * 0.053);
        let root = (cx + start * cos, cy + start * sin);
        let outer = (cx + end * cos, cy + end * sin);
        let half = if i % 3 == 0 { 5.0 } else { 2.6 };
        let ray = [
            root,
            (outer.0 - half * sin, outer.1 + half * cos),
            (outer.0 + half * sin, outer.1 - half * cos),
        ];
        let shade = if i % 3 == 0 { 0.29 } else { 0.54 };
        poly(px, &ray, mix(rgb, INK, shade), 0.0);
    }
}

fn twinkle(px: &mut Pixmap, center: (f32, f32), radius: f32, rgb: [u8; 3]) {
    let (x, y) = center;
    let arm = radius * 0.24;
    poly(
        px,
        &[
            (x, y - radius),
            (x + arm, y - arm),
            (x + radius, y),
            (x + arm, y + arm),
            (x, y + radius),
            (x - arm, y + arm),
            (x - radius, y),
            (x - arm, y - arm),
        ],
        rgb,
        0.0,
    );
}

// Vertices of the girdle and the smaller table cut, before tilting the jewel.
const GIRDLE: [(f32, f32); 8] = [
    (-0.23, -0.99),
    (0.35, -0.91),
    (0.68, -0.53),
    (0.70, 0.30),
    (0.25, 0.92),
    (-0.27, 0.96),
    (-0.67, 0.54),
    (-0.68, -0.36),
];
const TABLE: [(f32, f32); 6] = [
    (-0.26, -0.60),
    (0.22, -0.52),
    (0.41, -0.17),
    (0.27, 0.40),
    (-0.19, 0.55),
    (-0.43, 0.04),
];

/// The same eight-sided crystal at hero size or in a small inventory slot.
pub(super) fn jewel(px: &mut Pixmap, stone: Stone, center: (f32, f32), radius: f32) {
    let rgb = stone.rgb();
    let (cx, cy) = center;
    let light = mix(rgb, PAPER, 0.76);
    let dark = mix(rgb, INK, 0.68);
    glow(px, cx, cy, radius * 1.96, rgb, 207);
    glow(px, cx - radius * 0.17, cy - radius * 0.20, radius * 1.15, light, 170);

    let tilt = |(x, y)| {
        (
            cx + radius * (0.966 * x - 0.259 * y),
            cy + radius * (0.259 * x + 0.966 * y),
        )
    };
    let g = GIRDLE.map(tilt);
    let t = TABLE.map(tilt);
    let edge = (radius * 0.064).clamp(2.0, 9.0);
    poly(px, &g, dark, 0.0);
    let facets: &[Facet<'_>] = &[
        (&[g[0], g[1], t[1], t[0]], mix(rgb, PAPER, 0.81)),
        (&[g[1], g[2], t[2], t[1]], mix(rgb, PAPER, 0.25)),
        (&[g[2], g[3], t[3], t[2]], mix(rgb, INK, 0.53)),
        (&[g[3], g[4], t[3]], mix(rgb, PAPER, 0.12)),
        (&[g[4], g[5], t[4], t[3]], mix(rgb, INK, 0.40)),
        (&[g[5], g[6], t[5], t[4]], mix(rgb, PAPER, 0.22)),
        (&[g[6], g[7], t[5]], mix(rgb, INK, 0.17)),
        (&[g[7], g[0], t[0], t[5]], mix(rgb, PAPER, 0.55)),
    ];
    for (points, color) in facets {
        poly(px, points, *color, 0.0);
    }
    jewel_table(px, &t, light, rgb, mix(rgb, INK, 0.15));
    let seam = (edge * 0.59).max(2.0);
    for (outer, inner) in g.into_iter().zip([t[0], t[1], t[2], t[3], t[3], t[4], t[5], t[5]]) {
        line(px, &[outer, inner], dark, seam);
    }
    let table_edge = [t[0], t[1], t[2], t[3], t[4], t[5], t[0]];
    line(px, &table_edge, dark, seam);
    let rim = [g[0], g[1], g[2], g[3], g[4], g[5], g[6], g[7], g[0]];
    line(px, &rim, INK, edge);
    line(px, &[t[5], t[0], t[1]], light, seam);

    let shine = tilt((-0.29, -0.59));
    glow(px, shine.0, shine.1, radius * 0.47, light, 220);
    twinkle(px, shine, radius * 0.28, PAPER);
    if radius >= 60.0 {
        let second = tilt((0.35, 0.37));
        twinkle(px, second, radius * 0.12, light);
        circle(
            px,
            g[2].0 + radius * 0.15,
            g[2].1 - radius * 0.11,
            radius * 0.022,
            light,
        );
        circle(px, g[6].0 - radius * 0.16, g[6].1 + radius * 0.07, radius * 0.023, rgb);
    }
}

fn jewel_table(px: &mut Pixmap, points: &[(f32, f32); 6], light: [u8; 3], mid: [u8; 3], dark: [u8; 3]) {
    let mut path = PathBuilder::new();
    path.move_to(points[0].0, points[0].1);
    for &(x, y) in &points[1..] {
        path.line_to(x, y);
    }
    path.close();
    let Some(path) = path.finish() else { return };
    let stop = |at, [r, g, b]: [u8; 3]| GradientStop::new(at, Color::from_rgba8(r, g, b, 255));
    let shader = LinearGradient::new(
        Point::from_xy(points[0].0, points[0].1),
        Point::from_xy(points[3].0, points[3].1),
        vec![stop(0.0, light), stop(0.47, mid), stop(1.0, dark)],
        SpreadMode::Pad,
        Transform::identity(),
    );
    let mut paint = crate::channels::discord::awards_card::paint(mid, 255);
    if let Some(shader) = shader {
        paint.shader = shader;
    }
    px.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    px.stroke_path(
        &path,
        &paint,
        &Stroke {
            width: 2.0,
            ..Stroke::default()
        },
        Transform::identity(),
        None,
    );
}
