//! Original inked illustrations for the Jokers and the Snap.

use tiny_skia::{FillRule, LineCap, LineJoin, PathBuilder, Pixmap, Stroke, Transform};

use super::canvas::{
    Canvas, INK, MUTED, PAPER, Rgb, burst, circle, dots, frame, glow, line, mix, panel, poly,
    speed_lines,
};
use super::stones::jewel;
use super::{Joker, Person, Stone, spark};
use crate::channels::discord::awards_card::paint;

type Point = (f32, f32);
const VIOLET: Rgb = [184, 137, 255];
const GOLD: Rgb = [255, 200, 88];

pub(super) fn accent(card: Joker) -> Rgb {
    match card {
        Joker::Huang => [212, 240, 99],
        Joker::ChaiBreak => [255, 182, 103],
        Joker::MummyKaPhone => [255, 119, 179],
        Joker::JioNetworkDown => [109, 212, 255],
        Joker::LoduchandRestart => [142, 236, 170],
    }
}

pub(super) fn card_back(seconds_left: i64) -> Option<Vec<u8>> {
    let mut c = Canvas::new(1000, 1000, VIOLET)?;
    const CENTER: Point = (500.0, 484.0);
    rays(&mut c.px, CENTER, VIOLET);
    burst(
        &mut c.px,
        CENTER.0,
        CENTER.1,
        409.0,
        281.0,
        mix(INK, VIOLET, 0.58),
    );
    let back = [
        (228.0, 312.0),
        (548.0, 230.0),
        (651.0, 683.0),
        (320.0, 757.0),
    ];
    poly(&mut c.px, &back, mix(INK, VIOLET, 0.68), 12.0);
    let front = [
        (393.0, 236.0),
        (744.0, 300.0),
        (648.0, 760.0),
        (296.0, 694.0),
    ];
    poly(&mut c.px, &front, mix(INK, VIOLET, 0.27), 13.0);
    let inset = [
        (414.0, 271.0),
        (709.0, 326.0),
        (626.0, 722.0),
        (331.0, 667.0),
    ];
    poly(&mut c.px, &inset, VIOLET, 5.0);
    poly(
        &mut c.px,
        &[
            (419.0, 288.0),
            (692.0, 338.0),
            (621.0, 704.0),
            (348.0, 656.0),
        ],
        mix(INK, VIOLET, 0.49),
        0.0,
    );
    poly(
        &mut c.px,
        &[
            (545.0, 341.0),
            (646.0, 498.0),
            (503.0, 650.0),
            (398.0, 487.0),
        ],
        mix(INK, VIOLET, 0.20),
        7.0,
    );
    line(&mut c.px, &[(388.0, 634.0), (414.0, 639.0)], PAPER, 6.0);
    line(&mut c.px, &[(626.0, 353.0), (651.0, 359.0)], PAPER, 6.0);
    c.title_center("?", 522.0, 595.0, 253.0, 266.0, VIOLET);
    for (x, y, r) in [
        (205.0, 423.0, 33.0),
        (788.0, 392.0, 27.0),
        (764.0, 653.0, 36.0),
        (176.0, 645.0, 15.0),
    ] {
        spark(&mut c.px, x, y, r, PAPER);
    }
    c.center(
        "DOOMSDAY",
        500.0,
        95.0,
        790.0,
        35.0,
        mix(VIOLET, PAPER, 0.40),
    );
    c.title_center("MYSTERY CARD", 500.0, 183.0, 887.0, 113.0, VIOLET);
    panel(&mut c.px, 60.0, 814.0, 880.0, 120.0, mix(INK, VIOLET, 0.20));
    c.text("FIRST TAP WINS", 93.0, 868.0, 581.0, 47.0, PAPER);
    c.text("Hit Grab to flip it.", 96.0, 909.0, 541.0, 31.0, MUTED);
    let seconds = seconds_left.max(0);
    c.right(
        &format!("{}:{:02}", seconds / 60, seconds % 60),
        906.0,
        888.0,
        235.0,
        66.0,
        VIOLET,
    );
    frame(&mut c.px, VIOLET);
    c.finish()
}

pub(super) fn card_reveal(card: Joker, who: &Person) -> Option<Vec<u8>> {
    let accent = accent(card);
    let mut c = Canvas::new(1000, 1000, accent)?;
    let trap = card == Joker::Huang;
    let center = (500.0, if trap { 561.0 } else { 475.0 });
    rays(&mut c.px, center, accent);
    burst(
        &mut c.px,
        center.0,
        center.1,
        402.0,
        if trap { 211.0 } else { 266.0 },
        mix(INK, accent, 0.62),
    );
    dots(
        &mut c.px,
        184.0,
        center.1 - 133.0,
        624.0,
        256.0,
        mix(accent, PAPER, 0.33),
    );
    let (top, scale) = if trap { (276.0, 1.76) } else { (216.0, 1.79) };
    illustration(&mut c.px, card, (500.0 - 150.0 * scale, top), scale);
    for (x, y, r) in [
        (202.0, 402.0, 25.0),
        (800.0, 442.0, 28.0),
        (225.0, 629.0, 18.0),
        (775.0, 636.0, 14.0),
    ] {
        spark(&mut c.px, x, y, r, mix(PAPER, accent, 0.31));
    }
    c.center(
        "DOOMSDAY  /  MYSTERY CARD",
        500.0,
        85.0,
        859.0,
        34.0,
        mix(PAPER, accent, 0.42),
    );
    if trap {
        c.title_center("YOU JUST GOT", 500.0, 176.0, 880.0, 105.0, accent);
        c.title_center("HUANGED", 500.0, 302.0, 905.0, 162.0, accent);
        panel(&mut c.px, 286.0, 721.0, 428.0, 66.0, accent);
        c.center("THE MORE YOU BUY…", 500.0, 768.0, 390.0, 32.0, INK);
    } else {
        c.title_center(
            &card.name().to_uppercase(),
            500.0,
            189.0,
            887.0,
            105.0,
            accent,
        );
    }
    panel(&mut c.px, 56.0, 797.0, 888.0, 144.0, mix(INK, accent, 0.20));
    c.avatar(who, 120.0, 865.0, 43.0, accent);
    c.text(&who.name, 183.0, 855.0, 538.0, 42.0, PAPER);
    c.text(
        effect_label(card),
        184.0,
        908.0,
        724.0,
        34.0,
        mix(PAPER, accent, 0.28),
    );
    if trap {
        c.right("-25", 911.0, 861.0, 156.0, 49.0, accent);
    } else {
        c.right("UP TO +10", 911.0, 856.0, 182.0, 33.0, accent);
    }
    frame(&mut c.px, accent);
    c.finish()
}

fn effect_label(card: Joker) -> &'static str {
    match card {
        Joker::Huang => "Trap! Turns out you saved minus 25.",
        Joker::ChaiBreak => "Guard your Stones for 6 hours.",
        Joker::MummyKaPhone => "Cancel one incoming Clash.",
        Joker::JioNetworkDown => "Your next Clash rival lags 5 seconds.",
        Joker::LoduchandRestart => "Replay one Clash you lose.",
    }
}

fn rays(px: &mut Pixmap, (x, y): Point, accent: Rgb) {
    speed_lines(px, (x, y), mix(INK, accent, 0.40));
    glow(px, x, y, 396.0, accent, 135);
}

pub(super) fn illustration(px: &mut Pixmap, joker: Joker, origin: Point, scale: f32) {
    let mut d = Draw::new(px, origin, scale);
    match joker {
        Joker::Huang => huang(&mut d),
        Joker::ChaiBreak => chai(&mut d),
        Joker::MummyKaPhone => phone(&mut d),
        Joker::JioNetworkDown => network(&mut d),
        Joker::LoduchandRestart => restart(&mut d),
    }
}

fn huang(d: &mut Draw<'_>) {
    let leather = [28, 32, 41];
    let gleam = [83, 91, 98];
    let skin = [237, 165, 114];
    let warm = [254, 202, 149];
    let shade = [174, 104, 75];
    let lime = accent(Joker::Huang);
    // Jacket, folded lapels and an exaggerated pose for the hardware pitch.
    d.shape(leather, 7.0, |p| {
        p.move_to(36.0, 257.0);
        p.cubic_to(43.0, 213.0, 70.0, 198.0, 116.0, 181.0);
        p.line_to(176.0, 174.0);
        p.cubic_to(203.0, 185.0, 235.0, 192.0, 249.0, 218.0);
        p.line_to(275.0, 258.0);
        p.cubic_to(225.0, 283.0, 77.0, 292.0, 36.0, 257.0);
    });
    d.flat(
        &[
            (61.0, 249.0),
            (90.0, 216.0),
            (123.0, 192.0),
            (111.0, 224.0),
            (90.0, 247.0),
        ],
        gleam,
        0.0,
    );
    d.flat(
        &[
            (186.0, 185.0),
            (224.0, 202.0),
            (245.0, 222.0),
            (231.0, 234.0),
            (206.0, 212.0),
        ],
        gleam,
        0.0,
    );
    d.flat(
        &[
            (113.0, 183.0),
            (172.0, 177.0),
            (191.0, 223.0),
            (152.0, 257.0),
            (113.0, 220.0),
        ],
        mix(INK, lime, 0.17),
        4.0,
    );
    d.flat(
        &[
            (125.0, 157.0),
            (171.0, 152.0),
            (174.0, 189.0),
            (151.0, 212.0),
            (122.0, 186.0),
        ],
        shade,
        5.0,
    );
    d.flat(
        &[
            (114.0, 182.0),
            (140.0, 219.0),
            (151.0, 274.0),
            (117.0, 240.0),
            (98.0, 231.0),
            (109.0, 213.0),
            (92.0, 202.0),
        ],
        gleam,
        4.0,
    );
    d.flat(
        &[
            (177.0, 180.0),
            (152.0, 216.0),
            (151.0, 274.0),
            (177.0, 238.0),
            (196.0, 228.0),
            (184.0, 212.0),
            (201.0, 202.0),
        ],
        [63, 68, 82],
        4.0,
    );
    d.trace(&[(150.0, 251.0), (150.0, 274.0)], warm, 2.5);
    d.dot((130.0, 257.0), 3.0, warm);

    d.shape(skin, 6.0, |p| {
        p.move_to(94.0, 88.0);
        p.cubic_to(104.0, 51.0, 169.0, 39.0, 194.0, 70.0);
        p.cubic_to(209.0, 88.0, 200.0, 141.0, 188.0, 163.0);
        p.cubic_to(173.0, 194.0, 133.0, 193.0, 109.0, 170.0);
        p.cubic_to(96.0, 157.0, 102.0, 144.0, 95.0, 140.0);
        p.cubic_to(75.0, 129.0, 78.0, 108.0, 95.0, 110.0);
    });
    d.shape(warm, 0.0, |p| {
        p.move_to(117.0, 96.0);
        p.cubic_to(130.0, 84.0, 166.0, 77.0, 185.0, 79.0);
        p.cubic_to(194.0, 100.0, 181.0, 158.0, 163.0, 170.0);
        p.cubic_to(135.0, 171.0, 109.0, 136.0, 117.0, 96.0);
    });
    d.shape(leather, 5.0, |p| {
        p.move_to(88.0, 111.0);
        p.cubic_to(70.0, 91.0, 85.0, 59.0, 106.0, 48.0);
        p.cubic_to(139.0, 29.0, 170.0, 47.0, 204.0, 33.0);
        p.cubic_to(200.0, 52.0, 207.0, 57.0, 220.0, 64.0);
        p.cubic_to(194.0, 86.0, 157.0, 69.0, 123.0, 89.0);
        p.line_to(105.0, 119.0);
        p.line_to(97.0, 107.0);
    });
    d.curve(gleam, 4.0, |p| {
        p.move_to(98.0, 74.0);
        p.cubic_to(125.0, 51.0, 149.0, 66.0, 178.0, 57.0);
    });
    d.trace(
        &[
            (110.0, 113.0),
            (125.0, 112.0),
            (159.0, 108.0),
            (168.0, 111.0),
            (194.0, 107.0),
            (201.0, 108.0),
        ],
        INK,
        5.0,
    );
    d.flat(
        &[
            (125.0, 113.0),
            (155.0, 111.0),
            (150.0, 127.0),
            (131.0, 127.0),
        ],
        mix(warm, lime, 0.35),
        4.0,
    );
    d.flat(
        &[
            (169.0, 111.0),
            (195.0, 108.0),
            (191.0, 123.0),
            (176.0, 124.0),
        ],
        mix(warm, lime, 0.35),
        4.0,
    );
    d.dot((142.0, 117.0), 3.4, INK);
    d.dot((181.0, 115.0), 3.4, INK);
    d.trace(
        &[(164.0, 118.0), (168.0, 139.0), (161.0, 141.0)],
        shade,
        3.5,
    );
    d.shape(INK, 2.5, |p| {
        p.move_to(132.0, 149.0);
        p.quad_to(151.0, 155.0, 178.0, 143.0);
        p.quad_to(164.0, 179.0, 132.0, 149.0);
    });
    d.curve(PAPER, 4.0, |p| {
        p.move_to(141.0, 154.0);
        p.quad_to(155.0, 157.0, 169.0, 149.0);
    });

    // Generic twin-fan video card, no company marks.
    d.flat(
        &[
            (176.0, 199.0),
            (284.0, 178.0),
            (292.0, 227.0),
            (185.0, 247.0),
        ],
        gleam,
        5.0,
    );
    d.flat(
        &[
            (185.0, 204.0),
            (279.0, 185.0),
            (285.0, 220.0),
            (191.0, 239.0),
        ],
        leather,
        0.0,
    );
    for (x, y) in [(212.0, 220.0), (258.0, 211.0)] {
        d.dot((x, y), 15.0, INK);
        d.dot((x, y), 12.0, gleam);
        for (dx, dy) in [(9.0, 3.0), (-2.0, 9.0), (-8.0, -4.0), (3.0, -9.0)] {
            d.trace(&[(x, y), (x + dx, y + dy)], INK, 3.0);
        }
        d.dot((x, y), 4.0, lime);
    }
    d.trace(&[(205.0, 244.0), (257.0, 234.0)], GOLD, 3.0);
    d.shape(skin, 4.0, |p| {
        p.move_to(258.0, 247.0);
        p.quad_to(244.0, 230.0, 256.0, 231.0);
        p.line_to(271.0, 234.0);
        p.quad_to(282.0, 213.0, 289.0, 221.0);
        p.quad_to(294.0, 239.0, 277.0, 251.0);
        p.quad_to(265.0, 257.0, 258.0, 247.0);
    });
}

fn chai(d: &mut Draw<'_>) {
    let clay = [208, 103, 57];
    let lit = [255, 171, 98];
    let deep = [104, 47, 36];
    d.shape(deep, 6.0, |p| {
        p.move_to(36.0, 236.0);
        p.cubic_to(32.0, 212.0, 256.0, 205.0, 272.0, 233.0);
        p.cubic_to(275.0, 269.0, 104.0, 279.0, 51.0, 254.0);
        p.quad_to(38.0, 249.0, 36.0, 236.0);
    });
    d.shape(lit, 5.0, |p| {
        p.move_to(36.0, 232.0);
        p.cubic_to(53.0, 202.0, 256.0, 203.0, 272.0, 232.0);
        p.cubic_to(278.0, 261.0, 42.0, 265.0, 36.0, 232.0);
    });
    d.curve(PAPER, 3.0, |p| {
        p.move_to(49.0, 230.0);
        p.quad_to(89.0, 248.0, 144.0, 245.0);
    });
    d.shape(clay, 6.0, |p| {
        p.move_to(77.0, 139.0);
        p.quad_to(86.0, 208.0, 112.0, 236.0);
        p.quad_to(155.0, 251.0, 201.0, 234.0);
        p.quad_to(224.0, 198.0, 230.0, 135.0);
    });
    d.shape(deep, 0.0, |p| {
        p.move_to(189.0, 159.0);
        p.line_to(226.0, 151.0);
        p.quad_to(218.0, 209.0, 198.0, 232.0);
        p.line_to(162.0, 238.0);
        p.quad_to(181.0, 215.0, 189.0, 159.0);
    });
    d.curve(lit, 6.0, |p| {
        p.move_to(96.0, 167.0);
        p.quad_to(99.0, 201.0, 120.0, 225.0);
    });
    d.curve(lit, 3.0, |p| {
        p.move_to(102.0, 193.0);
        p.quad_to(159.0, 213.0, 209.0, 191.0);
    });
    d.shape(lit, 6.0, |p| {
        p.move_to(76.0, 135.0);
        p.cubic_to(81.0, 108.0, 228.0, 104.0, 231.0, 134.0);
        p.cubic_to(228.0, 164.0, 75.0, 168.0, 76.0, 135.0);
    });
    d.shape([153, 76, 43], 3.0, |p| {
        p.move_to(89.0, 136.0);
        p.cubic_to(95.0, 118.0, 210.0, 118.0, 216.0, 135.0);
        p.cubic_to(213.0, 151.0, 94.0, 157.0, 89.0, 136.0);
    });
    d.curve([255, 204, 161], 4.0, |p| {
        p.move_to(110.0, 138.0);
        p.cubic_to(133.0, 132.0, 157.0, 144.0, 189.0, 132.0);
    });
    for (x, y) in [(126.0, 115.0), (166.0, 104.0), (197.0, 113.0)] {
        d.curve(PAPER, 6.0, |p| {
            p.move_to(x, y);
            p.cubic_to(x - 29.0, y - 23.0, x + 27.0, y - 36.0, x + 5.0, y - 65.0);
        });
    }
}

fn phone(d: &mut Draw<'_>) {
    let pink = accent(Joker::MummyKaPhone);
    let shell = [87, 42, 103];
    d.flat(
        &[(88.0, 53.0), (192.0, 35.0), (228.0, 224.0), (117.0, 248.0)],
        shell,
        9.0,
    );
    d.flat(
        &[(98.0, 64.0), (184.0, 50.0), (213.0, 198.0), (126.0, 214.0)],
        pink,
        5.0,
    );
    d.flat(
        &[(104.0, 71.0), (180.0, 58.0), (184.0, 78.0), (110.0, 135.0)],
        mix(pink, PAPER, 0.39),
        0.0,
    );
    d.trace(&[(125.0, 55.0), (155.0, 50.0)], INK, 4.0);
    d.dot((172.0, 222.0), 8.0, pink);
    d.dot((157.0, 134.0), 32.0, [83, 33, 88]);
    d.shape(PAPER, 0.0, |p| {
        p.move_to(139.0, 115.0);
        p.line_to(147.0, 113.0);
        p.line_to(153.0, 124.0);
        p.line_to(148.0, 128.0);
        p.quad_to(150.0, 138.0, 163.0, 142.0);
        p.line_to(166.0, 137.0);
        p.line_to(177.0, 144.0);
        p.quad_to(177.0, 155.0, 166.0, 155.0);
        p.quad_to(138.0, 152.0, 135.0, 124.0);
        p.quad_to(133.0, 118.0, 139.0, 115.0);
    });
    for (x, y, direction) in [(83.0, 115.0, -1.0), (231.0, 130.0, 1.0)] {
        for radius in [11.0, 23.0, 35.0] {
            d.curve(pink, 5.0, |p| {
                p.move_to(x + direction * radius * 0.82, y - radius);
                p.quad_to(
                    x + direction * radius * 1.53,
                    y,
                    x + direction * radius * 0.82,
                    y + radius,
                );
            });
        }
    }
}

fn network(d: &mut Draw<'_>) {
    let blue = accent(Joker::JioNetworkDown);
    let steel = [56, 104, 152];
    let red = [255, 135, 96];
    for (i, h) in [31.0, 54.0, 79.0, 107.0].into_iter().enumerate() {
        let x = 61.0 + i as f32 * 47.0;
        let color = if i < 2 { blue } else { steel };
        d.flat(
            &[
                (x, 235.0 - h),
                (x + 30.0, 235.0 - h),
                (x + 30.0, 235.0),
                (x, 235.0),
            ],
            color,
            5.0,
        );
    }
    for extent in [35.0, 63.0, 94.0] {
        d.curve(blue, 9.0, |p| {
            p.move_to(145.0 - extent, 117.0 - extent * 0.40);
            p.quad_to(
                145.0,
                106.0 - extent * 1.14,
                145.0 + extent,
                117.0 - extent * 0.40,
            );
        });
    }
    d.dot((145.0, 112.0), 9.0, PAPER);
    let bolt = [
        (239.0, 43.0),
        (181.0, 144.0),
        (211.0, 145.0),
        (163.0, 253.0),
        (247.0, 129.0),
        (217.0, 127.0),
    ];
    d.flat(&bolt, red, 6.0);
    d.trace(&[(226.0, 70.0), (198.0, 132.0), (221.0, 135.0)], PAPER, 3.0);
}

fn restart(d: &mut Draw<'_>) {
    let green = accent(Joker::LoduchandRestart);
    let metal = [93, 136, 118];
    let dark = [31, 58, 68];
    d.curve(INK, 23.0, |p| {
        p.move_to(55.0, 166.0);
        p.cubic_to(30.0, 86.0, 106.0, 23.0, 171.0, 37.0);
        p.quad_to(213.0, 43.0, 231.0, 73.0);
        p.move_to(247.0, 124.0);
        p.cubic_to(273.0, 201.0, 202.0, 268.0, 129.0, 258.0);
        p.quad_to(89.0, 254.0, 66.0, 222.0);
    });
    d.curve(green, 14.0, |p| {
        p.move_to(55.0, 166.0);
        p.cubic_to(30.0, 86.0, 106.0, 23.0, 171.0, 37.0);
        p.quad_to(213.0, 43.0, 231.0, 73.0);
        p.move_to(247.0, 124.0);
        p.cubic_to(273.0, 201.0, 202.0, 268.0, 129.0, 258.0);
        p.quad_to(89.0, 254.0, 66.0, 222.0);
    });
    d.flat(&[(223.0, 47.0), (248.0, 91.0), (198.0, 87.0)], green, 5.0);
    d.flat(&[(75.0, 249.0), (49.0, 203.0), (101.0, 210.0)], green, 5.0);

    d.trace(&[(145.0, 104.0), (141.0, 83.0), (154.0, 70.0)], INK, 9.0);
    d.dot((157.0, 65.0), 12.0, INK);
    d.dot((157.0, 65.0), 8.0, green);
    d.flat(
        &[
            (89.0, 133.0),
            (107.0, 116.0),
            (194.0, 116.0),
            (214.0, 134.0),
            (209.0, 183.0),
            (191.0, 201.0),
            (111.0, 201.0),
            (92.0, 185.0),
        ],
        metal,
        6.0,
    );
    d.flat(
        &[
            (100.0, 146.0),
            (119.0, 134.0),
            (184.0, 134.0),
            (202.0, 145.0),
            (200.0, 174.0),
            (186.0, 187.0),
            (117.0, 187.0),
            (103.0, 172.0),
        ],
        dark,
        4.0,
    );
    d.trace(&[(116.0, 127.0), (182.0, 127.0)], PAPER, 3.0);
    for x in [128.0, 176.0] {
        d.trace(
            &[(x - 6.0, 158.0), (x, 151.0), (x + 6.0, 158.0)],
            green,
            5.0,
        );
    }
    d.curve(green, 3.0, |p| {
        p.move_to(143.0, 168.0);
        p.quad_to(152.0, 179.0, 161.0, 168.0);
    });
}

pub(super) fn snap(who: &Person) -> Option<Vec<u8>> {
    let mut c = Canvas::new(1200, 900, GOLD)?;
    rays(&mut c.px, (819.0, 300.0), GOLD);
    burst(&mut c.px, 828.0, 320.0, 345.0, 262.0, mix(INK, GOLD, 0.68));
    dots(
        &mut c.px,
        548.0,
        151.0,
        584.0,
        383.0,
        mix(GOLD, PAPER, 0.61),
    );
    for (stone, (x, y), r) in [
        (Stone::Space, (520.0, 142.0), 38.0),
        (Stone::Mind, (695.0, 97.0), 25.0),
        (Stone::Reality, (1022.0, 105.0), 35.0),
        (Stone::Power, (1101.0, 266.0), 38.0),
        (Stone::Time, (1083.0, 441.0), 30.0),
        (Stone::Soul, (615.0, 523.0), 32.0),
    ] {
        line(
            &mut c.px,
            &[(816.0, 277.0), (x, y)],
            mix(stone.rgb(), PAPER, 0.36),
            4.0,
        );
        jewel(&mut c.px, stone, (x, y), r);
    }
    snap_hand(&mut Draw::new(&mut c.px, (581.0, 108.0), 1.74));
    for (x, y, r) in [
        (829.0, 218.0, 41.0),
        (923.0, 113.0, 26.0),
        (991.0, 479.0, 22.0),
        (551.0, 433.0, 16.0),
    ] {
        spark(&mut c.px, x, y, r, PAPER);
    }
    c.text(
        "ALL SIX STONES",
        68.0,
        143.0,
        426.0,
        44.0,
        mix(GOLD, PAPER, 0.55),
    );
    c.title("SNAP!", 55.0, 329.0, 521.0, 180.0, GOLD);
    panel(&mut c.px, 63.0, 367.0, 388.0, 92.0, GOLD);
    c.center("+300 POINTS", 255.0, 432.0, 337.0, 51.0, INK);

    panel(&mut c.px, 57.0, 630.0, 1086.0, 196.0, mix(INK, GOLD, 0.16));
    c.avatar(who, 144.0, 718.0, 62.0, GOLD);
    c.text("SNAPPER", 231.0, 688.0, 855.0, 38.0, GOLD);
    c.text(&who.name, 229.0, 757.0, 864.0, 62.0, PAPER);
    c.text(
        "Doom loses his channels. The Stones scatter.",
        231.0,
        802.0,
        851.0,
        34.0,
        MUTED,
    );
    frame(&mut c.px, GOLD);
    c.finish()
}

fn snap_hand(d: &mut Draw<'_>) {
    let dark = [46, 46, 70];
    let metal = [101, 115, 144];
    let edge = [179, 203, 220];
    let warm = [206, 155, 91];
    d.shape(metal, 8.0, |p| {
        p.move_to(77.0, 288.0);
        p.line_to(95.0, 234.0);
        p.cubic_to(84.0, 211.0, 71.0, 193.0, 74.0, 163.0);
        p.line_to(84.0, 131.0);
        p.line_to(88.0, 70.0);
        p.cubic_to(90.0, 49.0, 111.0, 44.0, 117.0, 66.0);
        p.line_to(120.0, 115.0);
        p.line_to(131.0, 65.0);
        p.line_to(147.0, 28.0);
        p.cubic_to(161.0, 13.0, 177.0, 27.0, 170.0, 43.0);
        p.line_to(157.0, 81.0);
        p.line_to(153.0, 125.0);
        p.line_to(168.0, 107.0);
        p.line_to(183.0, 76.0);
        p.line_to(162.0, 67.0);
        p.cubic_to(149.0, 56.0, 162.0, 45.0, 175.0, 49.0);
        p.line_to(206.0, 61.0);
        p.quad_to(224.0, 70.0, 220.0, 85.0);
        p.line_to(205.0, 122.0);
        p.line_to(230.0, 107.0);
        p.cubic_to(248.0, 94.0, 262.0, 106.0, 255.0, 120.0);
        p.line_to(227.0, 149.0);
        p.line_to(217.0, 186.0);
        p.quad_to(210.0, 214.0, 185.0, 234.0);
        p.line_to(180.0, 288.0);
    });
    d.flat(
        &[
            (81.0, 166.0),
            (113.0, 127.0),
            (155.0, 133.0),
            (183.0, 154.0),
            (172.0, 210.0),
            (134.0, 234.0),
            (99.0, 216.0),
        ],
        dark,
        5.0,
    );
    d.flat(
        &[
            (89.0, 167.0),
            (117.0, 139.0),
            (152.0, 144.0),
            (171.0, 158.0),
            (164.0, 196.0),
            (138.0, 214.0),
            (107.0, 201.0),
        ],
        metal,
        0.0,
    );
    d.flat(
        &[
            (97.0, 163.0),
            (118.0, 145.0),
            (144.0, 148.0),
            (122.0, 165.0),
            (108.0, 191.0),
        ],
        edge,
        0.0,
    );
    d.trace(&[(110.0, 181.0), (133.0, 167.0), (155.0, 168.0)], warm, 5.0);
    d.trace(&[(194.0, 151.0), (212.0, 142.0), (236.0, 118.0)], edge, 4.0);
    for trace in [
        [(91.0, 91.0), (105.0, 89.0), (114.0, 85.0)],
        [(135.0, 77.0), (145.0, 80.0), (157.0, 83.0)],
        [(170.0, 104.0), (187.0, 110.0), (202.0, 120.0)],
    ] {
        d.trace(&trace, INK, 4.0);
    }
    d.flat(
        &[(88.0, 235.0), (183.0, 245.0), (183.0, 286.0), (70.0, 278.0)],
        dark,
        6.0,
    );
    d.flat(
        &[(87.0, 239.0), (182.0, 249.0), (177.0, 261.0), (84.0, 254.0)],
        warm,
        0.0,
    );
    d.trace(&[(94.0, 267.0), (167.0, 274.0)], edge, 3.0);
}

/// A small local coordinate system lets the same drawing work as a rule icon.
struct Draw<'a> {
    px: &'a mut Pixmap,
    origin: Point,
    scale: f32,
    transform: Transform,
}

impl<'a> Draw<'a> {
    fn new(px: &'a mut Pixmap, origin: Point, scale: f32) -> Self {
        Self {
            px,
            origin,
            scale,
            transform: Transform::from_row(scale, 0.0, 0.0, scale, origin.0, origin.1),
        }
    }

    fn at(&self, (x, y): Point) -> Point {
        (
            self.origin.0 + x * self.scale,
            self.origin.1 + y * self.scale,
        )
    }

    fn flat(&mut self, points: &[Point], color: Rgb, edge: f32) {
        let points: Vec<_> = points.iter().map(|&point| self.at(point)).collect();
        poly(self.px, &points, color, edge * self.scale);
    }

    fn trace(&mut self, points: &[Point], color: Rgb, width: f32) {
        let points: Vec<_> = points.iter().map(|&point| self.at(point)).collect();
        line(self.px, &points, color, width * self.scale);
    }

    fn dot(&mut self, p: Point, radius: f32, color: Rgb) {
        let (x, y) = self.at(p);
        circle(self.px, x, y, radius * self.scale, color);
    }

    fn curve(&mut self, color: Rgb, width: f32, build: impl FnOnce(&mut PathBuilder)) {
        let mut path = PathBuilder::new();
        build(&mut path);
        if let Some(path) = path.finish() {
            self.stroke(&path, color, width);
        }
    }

    fn shape(&mut self, color: Rgb, edge: f32, build: impl FnOnce(&mut PathBuilder)) {
        let mut path = PathBuilder::new();
        build(&mut path);
        path.close();
        if let Some(path) = path.finish() {
            self.px.fill_path(
                &path,
                &paint(color, 255),
                FillRule::Winding,
                self.transform,
                None,
            );
            if edge > 0.0 {
                self.stroke(&path, INK, edge);
            }
        }
    }

    fn stroke(&mut self, path: &tiny_skia::Path, color: Rgb, width: f32) {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.px
            .stroke_path(path, &paint(color, 255), &stroke, self.transform, None);
    }
}
