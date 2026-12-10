//! Raid posters and the original, path-drawn Doom illustration.

use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use super::canvas::{
    Canvas, INK, MUTED, PAPER, Rgb, burst, dots, frame, glow, line, mix, panel, poly, rect, score_label,
    speed_lines,
};
use super::{Person, Team};

type Point = (f32, f32);

const VENOM: Rgb = [152, 239, 100];
const ACID: Rgb = [207, 255, 144];
const EMBER: Rgb = [254, 108, 75];
const GOLD: Rgb = [255, 204, 88];
const MOSS: Rgb = [56, 147, 111];
const RED_SKY: Rgb = [158, 29, 51];
const RAIL: Rgb = [20, 26, 35];
const IRON_INK: Rgb = [9, 15, 23];

pub(super) fn raid(
    hp: i64,
    max_hp: i64,
    ends_label: &str,
    top: &[(Person, i64)],
    final_battle: bool,
) -> Option<Vec<u8>> {
    let (sky, accent, heading) = if final_battle {
        (RED_SKY, EMBER, ["FINAL", "BATTLE"])
    } else {
        (MOSS, VENOM, ["DOOM'S", "RAID"])
    };
    let mut card = Canvas::new(1200, 900, sky)?;
    let hp = hp.clamp(0, max_hp.max(0));
    let fraction = hp as f64 / max_hp.max(1) as f64;
    let percent = if hp > 0 {
        (i128::from(hp) * 100 / i128::from(max_hp)).max(1)
    } else {
        0
    };

    raid_sky(&mut card.px, sky, final_battle);
    doom(&mut card.px, (458.0, 23.0), 1.04, accent, false);
    card.text("DOOMSDAY", 66.0, 76.0, 460.0, 29.0, accent);
    card.title(heading[0], 63.0, 178.0, 530.0, 112.0, accent);
    card.title(heading[1], 63.0, 277.0, 530.0, 112.0, accent);

    let health_ink = if fraction > 0.66 {
        VENOM
    } else if fraction > 0.22 {
        GOLD
    } else {
        EMBER
    };
    burst(&mut card.px, 262.0, 376.0, 176.0, 81.0, health_ink);
    card.title_center(&format!("{percent}%"), 262.0, 399.0, 242.0, 82.0, health_ink);
    if !ends_label.trim().is_empty() {
        card.text(ends_label, 66.0, 491.0, 450.0, 40.0, PAPER);
    }
    if final_battle {
        team_stripes(&mut card.px);
    }

    panel(&mut card.px, 46.0, 530.0, 1108.0, 130.0, RAIL);
    card.text("DOOM'S HEALTH", 65.0, 572.0, 450.0, 32.0, PAPER);
    card.right(
        &format!("{} / {} HP", score_label(hp), score_label(max_hp.max(0))),
        1130.0,
        572.0,
        660.0,
        32.0,
        PAPER,
    );
    health_bar(&mut card.px, fraction as f32, health_ink);
    hitters(&mut card, top, accent);
    frame(&mut card.px, accent);
    card.finish()
}

pub(super) fn raid_result(won: bool, damage: i64, top: &[(Person, i64)], taken: Option<&str>) -> Option<Vec<u8>> {
    let (sky, accent, heading) = if won {
        ([27, 111, 104], GOLD, ["DOOM", "REPELLED!"])
    } else {
        (RED_SKY, EMBER, ["DOOM", "WINS!"])
    };
    let mut card = Canvas::new(1200, 900, sky)?;
    raid_sky(&mut card.px, sky, false);
    let taken = taken.filter(|name| !won && !name.trim().is_empty());
    let (y, scale) = if taken.is_some() { (31.0, 1.01) } else { (62.0, 1.04) };
    doom(&mut card.px, (466.0, y), scale, accent, won);
    if won {
        for &(x, y, r) in &[(996.0, 202.0, 37.0), (563.0, 300.0, 27.0), (1053.0, 82.0, 17.0)] {
            glint(&mut card.px, (x, y), r, accent);
        }
    }
    card.text("RAID RESULT", 66.0, 80.0, 520.0, 31.0, accent);
    card.title(heading[0], 63.0, 180.0, 560.0, 112.0, accent);
    card.title(heading[1], 63.0, 285.0, 625.0, 112.0, accent);
    burst(&mut card.px, 281.0, 402.0, 221.0, 88.0, accent);
    let damage = score_label(damage);
    let damage_size = (510.0 / damage.len() as f32).min(82.0);
    card.title_center(&damage, 282.0, 428.0, 350.0, damage_size, accent);
    card.text("TOTAL DAMAGE", 66.0, 524.0, 424.0, 35.0, PAPER);

    if let Some(channel) = taken {
        panel(&mut card.px, 46.0, 561.0, 1108.0, 99.0, [59, 26, 39]);
        rect(&mut card.px, 49.0, 565.0, 8.0, 91.0, EMBER);
        card.text("CHANNEL TAKEN", 68.0, 623.0, 320.0, 32.0, EMBER);
        card.right(&channel_name(channel), 1128.0, 623.0, 710.0, 44.0, PAPER);
    }
    hitters(&mut card, top, accent);
    frame(&mut card.px, accent);
    card.finish()
}

pub(super) fn takeover(channel: &str) -> Option<Vec<u8>> {
    let mut card = Canvas::new(1200, 500, RED_SKY)?;
    glow(&mut card.px, 956.0, 257.0, 435.0, EMBER, 117);
    speed_lines(&mut card.px, (965.0, 247.0), [111, 40, 54]);
    halo(&mut card.px, (948.0, 253.0), 213.0, [152, 45, 54]);
    doom(&mut card.px, (611.0, 0.0), 0.89, EMBER, false);

    let stamp = [(66.0, 107.0), (724.0, 87.0), (690.0, 345.0), (49.0, 362.0)];
    poly(&mut card.px, &stamp, [100, 28, 45], 12.0);
    line(
        &mut card.px,
        &[
            (86.0, 129.0),
            (697.0, 109.0),
            (669.0, 325.0),
            (73.0, 340.0),
            (86.0, 129.0),
        ],
        EMBER,
        5.0,
    );
    dots(&mut card.px, 114.0, 145.0, 530.0, 160.0, [131, 46, 53]);
    card.text("DOOMSDAY", 66.0, 76.0, 510.0, 29.0, EMBER);
    card.title("TAKEN", 111.0, 222.0, 552.0, 108.0, EMBER);
    card.title("BY DOOM", 106.0, 306.0, 552.0, 100.0, EMBER);
    panel(&mut card.px, 49.0, 378.0, 1102.0, 79.0, RAIL);
    rect(&mut card.px, 53.0, 382.0, 8.0, 71.0, EMBER);
    card.text(&channel_name(channel), 76.0, 436.0, 1040.0, 56.0, PAPER);
    frame(&mut card.px, EMBER);
    card.finish()
}

fn channel_name(name: &str) -> String {
    let name = name.trim();
    if name.starts_with('#') {
        name.to_owned()
    } else {
        format!("#{name}")
    }
}

fn team_stripes(px: &mut Pixmap) {
    for (i, team) in Team::ALL.into_iter().enumerate() {
        let x = 65.0 + 100.0 * i as f32;
        let color = team.rgb();
        poly(
            px,
            &[(x + 11.0, 499.0), (x + 100.0, 499.0), (x + 88.0, 515.0), (x, 515.0)],
            color,
            3.5,
        );
    }
}

fn raid_sky(px: &mut Pixmap, sky: Rgb, final_battle: bool) {
    let rim = if final_battle { EMBER } else { mix(sky, PAPER, 0.22) };
    glow(px, 833.0, 281.0, 510.0, sky, 220);
    glow(px, 965.0, 193.0, 345.0, rim, 107);
    speed_lines(px, (869.0, 227.0), mix(sky, INK, 0.57));
    halo(px, (857.0, 277.0), 244.0, mix(sky, INK, 0.08));
    if final_battle {
        for (i, team) in Team::ALL.into_iter().enumerate() {
            let x = 580.0 + i as f32 * 185.0;
            let y = if i.is_multiple_of(2) { 62.0 } else { 147.0 };
            let c = team.rgb();
            glow(px, x + 20.0, y + 46.0, 104.0, c, 160);
            poly(
                px,
                &[
                    (x - 108.0, y + 138.0),
                    (x + 95.0, y),
                    (x + 119.0, y - 6.0),
                    (x - 56.0, y + 132.0),
                ],
                c,
                3.0,
            );
        }
    }
}

fn halo(px: &mut Pixmap, (x, y): Point, radius: f32, color: Rgb) {
    let octagon = [
        (x - radius * 0.43, y - radius),
        (x + radius * 0.43, y - radius),
        (x + radius, y - radius * 0.43),
        (x + radius, y + radius * 0.43),
        (x + radius * 0.43, y + radius),
        (x - radius * 0.43, y + radius),
        (x - radius, y + radius * 0.43),
        (x - radius, y - radius * 0.43),
        (x - radius * 0.43, y - radius),
    ];
    line(px, &octagon, mix(color, INK, 0.67), 25.0);
    line(px, &octagon, color, 6.0);
    for &[dx, dy, r] in &[
        [-1.03, -0.60, 18.0],
        [0.79, -0.78, 29.0],
        [1.06, -0.23, 12.0],
        [-0.77, 0.64, 11.0],
        [0.71, 0.72, 24.0],
    ] {
        glint(px, (x + dx * radius, y + dy * radius), r, color);
    }
}

fn glint(px: &mut Pixmap, (x, y): Point, r: f32, color: Rgb) {
    poly(
        px,
        &[
            (x, y - r),
            (x + r * 0.18, y - r * 0.16),
            (x + r, y),
            (x + r * 0.18, y + r * 0.16),
            (x, y + r),
            (x - r * 0.18, y + r * 0.16),
            (x - r, y),
            (x - r * 0.18, y - r * 0.16),
        ],
        color,
        0.0,
    );
}

fn health_bar(px: &mut Pixmap, fraction: f32, color: Rgb) {
    const SEGMENTS: usize = 12;
    const STEP: f32 = 87.9;
    const WIDTH: f32 = 82.0;
    let lit = fraction * SEGMENTS as f32;
    let bright = mix(color, PAPER, 0.46);
    let dark = mix(color, INK, 0.41);
    poly(
        px,
        &[(79.0, 586.0), (1138.0, 586.0), (1121.0, 644.0), (62.0, 644.0)],
        INK,
        4.0,
    );
    for i in 0..SEGMENTS {
        let x = 67.0 + i as f32 * STEP;
        let fill = (lit - i as f32).clamp(0.0, 1.0) * WIDTH;
        let segment =
            |w: f32, top: f32, bottom: f32| [(x + 15.0, top), (x + 15.0 + w, top), (x + w, bottom), (x, bottom)];
        poly(px, &segment(WIDTH, 593.0, 635.0), [47, 49, 61], 0.0);
        if fill > 0.0 {
            poly(px, &segment(fill, 593.0, 635.0), dark, 0.0);
            poly(
                px,
                &[
                    (x + 15.0, 593.0),
                    (x + 15.0 + fill, 593.0),
                    (x + 3.0 + fill, 627.0),
                    (x + 3.0, 627.0),
                ],
                color,
                0.0,
            );
            line(px, &[(x + 16.0, 597.0), (x + 13.0 + fill, 597.0)], bright, 4.0);
        }
        // As the front breaks, the crack crosses the lit metal and continues
        // into the spent cells. Its location is stable as the bar animates.
        if fraction < 0.82 && fill < WIDTH && (fill > 0.0 || i.is_multiple_of(2) || fraction < 0.26) {
            let crack_x = x + 48.0;
            let crack = [
                (crack_x + 9.0, 593.0),
                (crack_x - 6.0, 604.0),
                (crack_x + 3.0, 611.0),
                (crack_x - 15.0, 624.0),
                (crack_x - 14.0, 635.0),
            ];
            let edge = crack.map(|(x, y)| (x + 4.0, y));
            line(px, &edge, [109, 95, 101], 3.0);
            line(px, &crack, INK, 4.5);
        }
    }
}

fn hitters(card: &mut Canvas, top: &[(Person, i64)], accent: Rgb) {
    panel(&mut card.px, 46.0, 669.0, 1108.0, 193.0, RAIL);
    rect(&mut card.px, 49.0, 673.0, 1102.0, 5.0, accent);
    card.text("TOP HITTERS", 68.0, 714.0, 494.0, 33.0, accent);
    card.right("DAMAGE", 1127.0, 714.0, 300.0, 28.0, MUTED);
    if top.is_empty() {
        card.text("No hits yet", 68.0, 786.0, 1000.0, 42.0, PAPER);
    }
    for (i, (person, dmg)) in top.iter().take(3).enumerate() {
        let y = 742.0 + i as f32 * 44.0;
        line(&mut card.px, &[(67.0, y - 17.0), (1131.0, y - 17.0)], [60, 69, 83], 2.0);
        card.text(&(i + 1).to_string(), 71.0, y + 13.0, 42.0, 30.0, accent);
        card.avatar(person, 133.0, y + 5.0, 18.0, accent);
        card.text(&person.name, 166.0, y + 14.0, 705.0, 35.0, PAPER);
        card.right(&score_label(*dmg), 1127.0, y + 14.0, 233.0, 35.0, PAPER);
    }
}

/// The viewbox keeps the plate work, folds, and ink weights consistent between
/// the half-page fight poster and the wide takeover panel.
struct Inker<'a> {
    px: &'a mut Pixmap,
    origin: Point,
    scale: f32,
    transform: Transform,
}

impl<'a> Inker<'a> {
    fn new(px: &'a mut Pixmap, (x, y): Point, scale: f32) -> Self {
        Self {
            px,
            origin: (x, y),
            scale,
            transform: Transform::from_row(scale, 0.0, 0.0, scale, x, y),
        }
    }

    fn paint(color: Rgb) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], 255);
        paint.anti_alias = true;
        paint
    }

    fn fill(&mut self, path: &Path, color: Rgb, width: f32) {
        self.px
            .fill_path(path, &Self::paint(color), FillRule::Winding, self.transform, None);
        if width > 0.0 {
            self.stroke(path, IRON_INK, width);
        }
    }

    fn stroke(&mut self, path: &Path, color: Rgb, width: f32) {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.px
            .stroke_path(path, &Self::paint(color), &stroke, self.transform, None);
    }

    fn contour(&mut self, color: Rgb, width: f32, build: impl FnOnce(&mut PathBuilder)) {
        let mut path = PathBuilder::new();
        build(&mut path);
        path.close();
        if let Some(path) = path.finish() {
            self.fill(&path, color, width);
        }
    }

    fn plate(&mut self, points: &[Point], color: Rgb, width: f32) {
        if let Some(path) = points_to_path(points, true) {
            self.fill(&path, color, width);
        }
    }

    fn trace(&mut self, points: &[Point], color: Rgb, width: f32) {
        if let Some(path) = points_to_path(points, false) {
            self.stroke(&path, color, width);
        }
    }

    fn pin(&mut self, (x, y): Point, radius: f32, color: Rgb) {
        if let Some(path) = PathBuilder::from_circle(x, y, radius) {
            self.fill(&path, color, 3.1);
        }
    }

    fn glow(&mut self, (x, y): Point, radius: f32, color: Rgb, alpha: u8) {
        glow(
            self.px,
            x * self.scale + self.origin.0,
            y * self.scale + self.origin.1,
            radius * self.scale,
            color,
            alpha,
        );
    }
}

fn points_to_path(points: &[Point], closed: bool) -> Option<Path> {
    let (&(x, y), rest) = points.split_first()?;
    let mut p = PathBuilder::new();
    p.move_to(x, y);
    for &(x, y) in rest {
        p.line_to(x, y);
    }
    if closed {
        p.close();
    }
    p.finish()
}

fn doom(px: &mut Pixmap, origin: Point, scale: f32, rim: Rgb, defeated: bool) {
    let mut d = Inker::new(px, origin, scale);
    cloak(&mut d, rim);
    breastplate(&mut d, rim);
    mask(&mut d, rim, defeated);
    gauntlet(&mut d, rim, defeated);
}

fn cloak(d: &mut Inker<'_>, rim: Rgb) {
    const DEEP: Rgb = [23, 51, 52];
    const FOLD: Rgb = [33, 75, 68];
    const LIT: Rgb = [68, 124, 100];

    d.contour(DEEP, 13.0, |p| {
        p.move_to(29.0, 591.0);
        p.cubic_to(56.0, 518.0, 70.0, 433.0, 143.0, 376.0);
        p.cubic_to(190.0, 324.0, 186.0, 236.0, 214.0, 148.0);
        p.cubic_to(242.0, 63.0, 297.0, 21.0, 358.0, 18.0);
        p.cubic_to(434.0, 3.0, 483.0, 26.0, 520.0, 91.0);
        p.cubic_to(550.0, 140.0, 552.0, 225.0, 582.0, 292.0);
        p.cubic_to(613.0, 350.0, 673.0, 368.0, 707.0, 442.0);
        p.line_to(726.0, 606.0);
    });
    d.contour(FOLD, 0.0, |p| {
        p.move_to(36.0, 587.0);
        p.cubic_to(77.0, 490.0, 86.0, 442.0, 151.0, 389.0);
        p.cubic_to(202.0, 329.0, 203.0, 251.0, 231.0, 157.0);
        p.cubic_to(257.0, 77.0, 305.0, 37.0, 370.0, 26.0);
        p.cubic_to(427.0, 16.0, 473.0, 38.0, 499.0, 75.0);
        p.cubic_to(422.0, 40.0, 343.0, 57.0, 292.0, 121.0);
        p.cubic_to(262.0, 162.0, 257.0, 218.0, 246.0, 279.0);
        p.cubic_to(219.0, 406.0, 154.0, 423.0, 125.0, 496.0);
        p.line_to(107.0, 580.0);
    });
    d.contour(LIT, 0.0, |p| {
        p.move_to(199.0, 309.0);
        p.cubic_to(213.0, 263.0, 212.0, 211.0, 236.0, 153.0);
        p.cubic_to(256.0, 90.0, 304.0, 46.0, 364.0, 31.0);
        p.cubic_to(393.0, 25.0, 421.0, 26.0, 447.0, 41.0);
        p.cubic_to(381.0, 33.0, 326.0, 56.0, 288.0, 117.0);
        p.cubic_to(247.0, 164.0, 246.0, 251.0, 199.0, 309.0);
    });
    let mut halftone = PathBuilder::new();
    for (row, left) in [286.0, 274.0, 267.0, 260.0, 252.0, 248.0, 243.0]
        .into_iter()
        .enumerate()
    {
        let y = 94.0 + row as f32 * 12.0;
        for col in 0..4 {
            let x = left + col as f32 * 8.0;
            if let Some(dot) = PathBuilder::from_circle(x, y, 2.1 + col as f32 * 0.28) {
                halftone.push_path(&dot);
            }
        }
    }
    if let Some(halftone) = halftone.finish() {
        d.fill(&halftone, FOLD, 0.0);
    }
    d.contour(IRON_INK, 0.0, |p| {
        p.move_to(151.0, 439.0);
        p.cubic_to(222.0, 371.0, 225.0, 296.0, 246.0, 205.0);
        p.cubic_to(268.0, 102.0, 319.0, 54.0, 387.0, 56.0);
        p.cubic_to(467.0, 59.0, 505.0, 124.0, 525.0, 228.0);
        p.cubic_to(540.0, 322.0, 596.0, 367.0, 641.0, 441.0);
        p.line_to(552.0, 473.0);
        p.line_to(327.0, 409.0);
        p.line_to(247.0, 471.0);
    });
    d.contour(mix(FOLD, rim, 0.21), 0.0, |p| {
        p.move_to(463.0, 58.0);
        p.cubic_to(515.0, 69.0, 531.0, 133.0, 545.0, 192.0);
        p.cubic_to(567.0, 300.0, 595.0, 325.0, 663.0, 379.0);
        p.line_to(687.0, 428.0);
        p.cubic_to(600.0, 370.0, 557.0, 326.0, 526.0, 225.0);
        p.cubic_to(515.0, 155.0, 501.0, 93.0, 463.0, 58.0);
    });
    d.trace(
        &[(156.0, 373.0), (183.0, 335.0), (209.0, 263.0)],
        mix(LIT, rim, 0.18),
        7.0,
    );
    d.trace(&[(126.0, 404.0), (97.0, 449.0), (70.0, 511.0)], LIT, 5.0);
    d.trace(&[(454.0, 40.0), (484.0, 53.0), (504.0, 73.0)], mix(LIT, rim, 0.44), 4.0);
    for i in 0..6 {
        let x = 199.0 + i as f32 * 7.4;
        let y = 367.0 - i as f32 * 17.0;
        d.trace(&[(x - 14.0, y + 19.0), (x + 11.0, y)], IRON_INK, 3.3);
    }
}

fn breastplate(d: &mut Inker<'_>, rim: Rgb) {
    const STEEL: Rgb = [94, 122, 121];
    const EDGE: Rgb = [166, 188, 167];
    const SHADOW: Rgb = [44, 72, 82];

    d.plate(
        &[
            (122.0, 485.0),
            (182.0, 400.0),
            (247.0, 374.0),
            (309.0, 342.0),
            (464.0, 344.0),
            (547.0, 372.0),
            (625.0, 419.0),
            (661.0, 575.0),
            (99.0, 585.0),
        ],
        SHADOW,
        11.0,
    );
    d.plate(
        &[
            (108.0, 505.0),
            (134.0, 435.0),
            (178.0, 394.0),
            (234.0, 371.0),
            (279.0, 417.0),
            (234.0, 477.0),
            (173.0, 482.0),
        ],
        STEEL,
        8.0,
    );
    d.plate(
        &[(127.0, 463.0), (159.0, 417.0), (220.0, 389.0), (196.0, 422.0)],
        EDGE,
        0.0,
    );
    d.plate(
        &[
            (114.0, 518.0),
            (177.0, 486.0),
            (237.0, 480.0),
            (266.0, 445.0),
            (246.0, 503.0),
            (179.0, 510.0),
            (117.0, 550.0),
        ],
        SHADOW,
        7.0,
    );
    d.plate(
        &[
            (178.0, 534.0),
            (257.0, 521.0),
            (285.0, 479.0),
            (293.0, 508.0),
            (265.0, 549.0),
            (190.0, 563.0),
            (121.0, 602.0),
            (115.0, 571.0),
        ],
        STEEL,
        7.0,
    );
    d.plate(
        &[
            (261.0, 438.0),
            (300.0, 396.0),
            (380.0, 429.0),
            (488.0, 398.0),
            (522.0, 452.0),
            (471.0, 514.0),
            (353.0, 539.0),
            (300.0, 512.0),
        ],
        STEEL,
        8.0,
    );
    d.plate(
        &[
            (271.0, 438.0),
            (301.0, 407.0),
            (383.0, 442.0),
            (488.0, 410.0),
            (496.0, 422.0),
            (383.0, 460.0),
            (309.0, 431.0),
            (281.0, 458.0),
        ],
        EDGE,
        0.0,
    );
    d.plate(
        &[
            (294.0, 533.0),
            (353.0, 552.0),
            (484.0, 523.0),
            (507.0, 539.0),
            (475.0, 567.0),
            (358.0, 591.0),
            (278.0, 572.0),
        ],
        SHADOW,
        8.0,
    );
    d.plate(
        &[
            (298.0, 382.0),
            (314.0, 326.0),
            (447.0, 326.0),
            (471.0, 369.0),
            (433.0, 419.0),
            (379.0, 429.0),
        ],
        IRON_INK,
        9.0,
    );
    d.trace(
        &[(304.0, 380.0), (380.0, 416.0), (432.0, 404.0), (462.0, 372.0)],
        [97, 128, 107],
        7.0,
    );
    d.trace(
        &[(121.0, 500.0), (173.0, 476.0), (202.0, 473.0)],
        mix(EDGE, rim, 0.23),
        3.8,
    );
    for point in [(191.0, 446.0), (214.0, 431.0), (284.0, 471.0), (470.0, 452.0)] {
        d.pin(point, 7.0, EDGE);
    }
}

fn mask(d: &mut Inker<'_>, rim: Rgb, defeated: bool) {
    const STEEL: Rgb = [130, 154, 157];
    const SILVER: Rgb = [190, 211, 200];
    const EDGE: Rgb = [216, 227, 208];
    const SHADE: Rgb = [65, 91, 104];
    const MOUTH: Rgb = [37, 56, 68];
    d.plate(
        &[
            (262.0, 182.0),
            (286.0, 123.0),
            (343.0, 91.0),
            (413.0, 92.0),
            (473.0, 124.0),
            (501.0, 192.0),
            (488.0, 274.0),
            (456.0, 339.0),
            (408.0, 387.0),
            (352.0, 377.0),
            (295.0, 327.0),
            (268.0, 283.0),
        ],
        STEEL,
        10.0,
    );
    d.plate(
        &[
            (262.0, 180.0),
            (292.0, 121.0),
            (345.0, 100.0),
            (377.0, 114.0),
            (363.0, 171.0),
            (313.0, 160.0),
            (283.0, 189.0),
        ],
        SILVER,
        0.0,
    );
    d.plate(
        &[
            (393.0, 107.0),
            (421.0, 97.0),
            (470.0, 125.0),
            (492.0, 172.0),
            (458.0, 158.0),
            (407.0, 171.0),
        ],
        SHADE,
        0.0,
    );
    d.plate(
        &[
            (264.0, 222.0),
            (308.0, 250.0),
            (354.0, 250.0),
            (331.0, 329.0),
            (297.0, 321.0),
            (276.0, 276.0),
        ],
        SHADE,
        5.0,
    );
    d.plate(
        &[
            (414.0, 250.0),
            (460.0, 237.0),
            (492.0, 197.0),
            (484.0, 275.0),
            (450.0, 338.0),
            (422.0, 316.0),
            (440.0, 278.0),
        ],
        SHADE,
        5.0,
    );
    d.plate(
        &[
            (268.0, 199.0),
            (306.0, 175.0),
            (366.0, 185.0),
            (381.0, 206.0),
            (351.0, 235.0),
            (302.0, 229.0),
        ],
        IRON_INK,
        7.0,
    );
    d.plate(
        &[
            (385.0, 204.0),
            (407.0, 180.0),
            (457.0, 168.0),
            (487.0, 187.0),
            (462.0, 225.0),
            (410.0, 238.0),
        ],
        IRON_INK,
        7.0,
    );
    d.plate(
        &[
            (282.0, 190.0),
            (306.0, 173.0),
            (364.0, 181.0),
            (374.0, 193.0),
            (308.0, 187.0),
        ],
        EDGE,
        0.0,
    );
    d.plate(
        &[
            (402.0, 182.0),
            (456.0, 165.0),
            (476.0, 174.0),
            (452.0, 175.0),
            (400.0, 190.0),
        ],
        mix(SILVER, rim, 0.29),
        0.0,
    );
    d.plate(
        &[
            (381.0, 154.0),
            (397.0, 192.0),
            (418.0, 254.0),
            (401.0, 282.0),
            (364.0, 278.0),
            (346.0, 252.0),
            (368.0, 192.0),
        ],
        SILVER,
        6.0,
    );
    d.plate(
        &[
            (382.0, 164.0),
            (392.0, 203.0),
            (409.0, 252.0),
            (400.0, 270.0),
            (383.0, 253.0),
        ],
        SHADE,
        0.0,
    );
    d.trace(&[(377.0, 205.0), (362.0, 250.0), (380.0, 251.0)], EDGE, 4.0);
    d.plate(
        &[
            (302.0, 316.0),
            (337.0, 286.0),
            (383.0, 289.0),
            (431.0, 282.0),
            (454.0, 323.0),
            (415.0, 373.0),
            (366.0, 370.0),
        ],
        SILVER,
        7.0,
    );
    d.plate(
        &[
            (328.0, 312.0),
            (364.0, 302.0),
            (412.0, 297.0),
            (425.0, 310.0),
            (409.0, 342.0),
            (358.0, 347.0),
        ],
        MOUTH,
        7.0,
    );
    for i in 0..5 {
        let x = 349.0 + 13.9 * i as f32;
        let y = 318.0 - 1.45 * i as f32;
        d.trace(&[(x, y), (x + 7.0, y + 15.0)], SHADE, 6.0);
    }
    d.plate(
        &[
            (344.0, 351.0),
            (365.0, 357.0),
            (414.0, 351.0),
            (407.0, 366.0),
            (373.0, 369.0),
        ],
        STEEL,
        0.0,
    );
    d.trace(&[(322.0, 267.0), (304.0, 264.0), (285.0, 250.0)], SILVER, 4.5);
    d.trace(
        &[(480.0, 241.0), (464.0, 271.0), (449.0, 279.0)],
        mix(STEEL, rim, 0.34),
        5.0,
    );
    for point in [
        (301.0, 146.0),
        (323.0, 130.0),
        (444.0, 127.0),
        (470.0, 147.0),
        (287.0, 278.0),
        (303.0, 297.0),
        (466.0, 295.0),
        (447.0, 306.0),
        (418.0, 354.0),
        (359.0, 353.0),
    ] {
        d.pin(point, 6.0, EDGE);
    }

    let eye = if defeated { [102, 154, 94] } else { ACID };
    let eye_glow = if defeated { 40 } else { 118 };
    d.glow((330.0, 208.0), 51.0, VENOM, eye_glow);
    d.glow((434.0, 205.0), 51.0, VENOM, eye_glow);
    d.plate(
        &[
            (292.0, 198.0),
            (311.0, 197.0),
            (357.0, 211.0),
            (347.0, 219.0),
            (310.0, 214.0),
        ],
        eye,
        0.0,
    );
    d.plate(
        &[
            (406.0, 209.0),
            (449.0, 187.0),
            (471.0, 184.0),
            (453.0, 207.0),
            (419.0, 219.0),
        ],
        eye,
        0.0,
    );
    d.trace(&[(311.0, 203.0), (344.0, 214.0)], mix(eye, PAPER, 0.48), 3.3);
    d.trace(&[(421.0, 212.0), (453.0, 195.0)], mix(eye, PAPER, 0.48), 3.3);
    if defeated {
        let scar = [
            (459.0, 114.0),
            (443.0, 152.0),
            (452.0, 166.0),
            (431.0, 194.0),
            (439.0, 223.0),
            (419.0, 254.0),
        ];
        d.trace(&scar.map(|(x, y)| (x - 3.0, y + 2.0)), SILVER, 4.5);
        d.trace(&scar, IRON_INK, 6.5);
        d.trace(&[(439.0, 223.0), (465.0, 234.0), (474.0, 257.0)], IRON_INK, 4.5);
    }
}

fn gauntlet(d: &mut Inker<'_>, rim: Rgb, defeated: bool) {
    const STEEL: Rgb = [121, 154, 147];
    const LIGHT: Rgb = [190, 208, 179];
    const SHADE: Rgb = [48, 79, 83];
    const DEEP: Rgb = [36, 58, 68];
    let shift = if defeated { 57.0 } else { 0.0 };
    if !defeated {
        d.glow((602.0, 333.0), 118.0, VENOM, 86);
    }
    let mut hand = Inker::new(d.px, (d.origin.0, d.origin.1 + shift * d.scale), d.scale);
    hand.plate(
        &[
            (474.0, 558.0),
            (491.0, 458.0),
            (539.0, 414.0),
            (551.0, 338.0),
            (590.0, 317.0),
            (666.0, 370.0),
            (678.0, 453.0),
            (662.0, 570.0),
            (601.0, 621.0),
        ],
        DEEP,
        12.0,
    );
    hand.plate(
        &[
            (478.0, 527.0),
            (500.0, 455.0),
            (549.0, 421.0),
            (609.0, 448.0),
            (636.0, 503.0),
            (601.0, 559.0),
            (526.0, 576.0),
        ],
        SHADE,
        9.0,
    );
    hand.plate(
        &[
            (482.0, 519.0),
            (518.0, 456.0),
            (561.0, 442.0),
            (606.0, 469.0),
            (583.0, 522.0),
            (528.0, 543.0),
        ],
        STEEL,
        7.0,
    );
    hand.plate(
        &[
            (495.0, 514.0),
            (524.0, 467.0),
            (559.0, 453.0),
            (588.0, 470.0),
            (530.0, 493.0),
        ],
        LIGHT,
        0.0,
    );
    hand.plate(
        &[
            (516.0, 412.0),
            (539.0, 368.0),
            (585.0, 348.0),
            (640.0, 376.0),
            (668.0, 415.0),
            (646.0, 458.0),
            (606.0, 483.0),
            (544.0, 453.0),
        ],
        STEEL,
        9.0,
    );
    hand.plate(
        &[
            (617.0, 438.0),
            (649.0, 389.0),
            (674.0, 403.0),
            (667.0, 443.0),
            (644.0, 474.0),
            (610.0, 482.0),
        ],
        SHADE,
        5.5,
    );
    hand.plate(
        &[
            (517.0, 408.0),
            (491.0, 383.0),
            (501.0, 347.0),
            (533.0, 344.0),
            (566.0, 372.0),
            (579.0, 400.0),
            (557.0, 425.0),
        ],
        STEEL,
        8.0,
    );
    hand.plate(
        &[
            (504.0, 360.0),
            (531.0, 349.0),
            (555.0, 372.0),
            (530.0, 370.0),
            (506.0, 380.0),
        ],
        LIGHT,
        0.0,
    );
    for (points, shade) in [
        (
            [
                (531.0, 350.0),
                (539.0, 312.0),
                (561.0, 285.0),
                (589.0, 294.0),
                (604.0, 327.0),
                (575.0, 374.0),
                (549.0, 369.0),
            ],
            STEEL,
        ),
        (
            [
                (570.0, 360.0),
                (589.0, 312.0),
                (616.0, 301.0),
                (638.0, 318.0),
                (649.0, 341.0),
                (620.0, 386.0),
                (590.0, 383.0),
            ],
            LIGHT,
        ),
        (
            [
                (615.0, 380.0),
                (640.0, 332.0),
                (669.0, 328.0),
                (692.0, 351.0),
                (691.0, 369.0),
                (660.0, 411.0),
                (633.0, 416.0),
            ],
            STEEL,
        ),
        (
            [
                (648.0, 408.0),
                (682.0, 369.0),
                (705.0, 367.0),
                (721.0, 384.0),
                (716.0, 409.0),
                (693.0, 436.0),
                (668.0, 436.0),
            ],
            SHADE,
        ),
    ] {
        hand.plate(&points, shade, 7.0);
        let highlight = [points[1], points[2], points[3]];
        hand.trace(&highlight, mix(LIGHT, rim, 0.21), 4.8);
        let bend = [points[5], points[6], points[0]];
        hand.trace(&bend, DEEP, 5.5);
    }
    for point in [
        (537.0, 395.0),
        (582.0, 421.0),
        (611.0, 444.0),
        (509.0, 514.0),
        (556.0, 507.0),
    ] {
        hand.pin(point, 7.0, LIGHT);
    }
    hand.trace(&[(551.0, 417.0), (583.0, 442.0), (622.0, 453.0)], LIGHT, 4.0);
    if !defeated {
        hand.trace(
            &[
                (600.0, 276.0),
                (618.0, 251.0),
                (634.0, 271.0),
                (650.0, 254.0),
                (647.0, 230.0),
            ],
            VENOM,
            6.0,
        );
        hand.trace(
            &[(669.0, 304.0), (681.0, 278.0), (706.0, 286.0), (714.0, 262.0)],
            ACID,
            5.0,
        );
        hand.plate(&[(566.0, 255.0), (586.0, 229.0), (580.0, 265.0)], ACID, 0.0);
        hand.plate(&[(640.0, 210.0), (650.0, 185.0), (656.0, 214.0)], VENOM, 0.0);
    }
}
