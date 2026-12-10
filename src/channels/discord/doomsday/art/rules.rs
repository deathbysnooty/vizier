//! Six illustrated panels shared by the launch post, Discord pager and live stats.

use tiny_skia::Pixmap;

use super::canvas::{
    Canvas, INK, MUTED, PAPER, Rgb, burst, circle, dots, frame, glow, line, mix, panel, poly, rect,
    speed_lines,
};
use super::jokers;
use super::stones::jewel;
use super::{Joker, RULE_PAGES, Stone, raid, spark};

const GREEN: Rgb = [153, 231, 133];
const BLUE: Rgb = [124, 195, 255];
const RED: Rgb = [255, 130, 106];
const LILAC: Rgb = [200, 151, 255];
const GOLD: Rgb = [255, 195, 99];
const TEAL: Rgb = [111, 226, 199];

pub(super) fn rules(page: usize, squads_enabled: bool) -> Option<Vec<u8>> {
    let (accent, title, body): (Rgb, &str, fn(&mut Canvas, bool)) = match page {
        1 => (GREEN, "DOOMSDAY", cover),
        2 => (BLUE, "THE STONES", stones),
        3 => (RED, "DOOM'S RAIDS", raids),
        4 => (LILAC, "MYSTERY CARDS", mystery),
        5 if squads_enabled => (GOLD, "SQUADS & FINAL", squads),
        5 => (GOLD, "FINAL BATTLE & TITLES", final_battle),
        6 => (TEAL, "POINTS TABLE", points),
        _ => return None,
    };
    let mut c = Canvas::new(1200, 1200, accent)?;
    speed_lines(&mut c.px, (757.0, 420.0), mix(INK, accent, 0.34));
    body(&mut c, squads_enabled);
    c.text(
        "MLCI  /  HOW TO PLAY",
        65.0,
        81.0,
        747.0,
        30.0,
        mix(accent, PAPER, 0.43),
    );
    c.right(
        &format!("{page} / {RULE_PAGES}"),
        1133.0,
        81.0,
        153.0,
        31.0,
        PAPER,
    );
    let title_size = match (page, squads_enabled) {
        (1, _) => 135.0,
        (5, false) => 102.0,
        _ => 118.0,
    };
    c.title(title, 61.0, 192.0, 1081.0, title_size, accent);
    frame(&mut c.px, accent);
    c.finish()
}

fn cover(c: &mut Canvas, squads_enabled: bool) {
    // A shattered portal behind the same original armoured tyrant as the raid.
    glow(&mut c.px, 709.0, 540.0, 458.0, GREEN, 185);
    circle(&mut c.px, 729.0, 532.0, 279.0, mix(INK, GREEN, 0.30));
    circle(&mut c.px, 729.0, 532.0, 263.0, mix(INK, GREEN, 0.79));
    circle(&mut c.px, 723.0, 535.0, 242.0, mix(INK, GREEN, 0.25));
    for i in 0..18 {
        let (sine, cosine) = (i as f32 * std::f32::consts::TAU / 18.0).sin_cos();
        let tip = (729.0 + 310.0 * cosine, 532.0 + 310.0 * sine);
        let near = (729.0 + 285.0 * cosine, 532.0 + 285.0 * sine);
        line(&mut c.px, &[near, tip], mix(GREEN, PAPER, 0.52), 4.0);
    }
    raid::doom(&mut c.px, (319.0, 217.0), 1.12, GREEN, false);
    for (x, y, r) in [
        (434.0, 298.0, 21.0),
        (944.0, 291.0, 29.0),
        (1099.0, 566.0, 26.0),
        (373.0, 623.0, 18.0),
    ] {
        spark(&mut c.px, x, y, r, mix(GREEN, PAPER, 0.61));
    }
    for (i, stone) in Stone::ALL.into_iter().enumerate() {
        let x = 146.0 + (i % 2) as f32 * 124.0;
        let y = 369.0 + (i / 2) as f32 * 123.0 - (i % 2) as f32 * 22.0;
        circle(&mut c.px, x, y, 46.0, mix(INK, stone.rgb(), 0.29));
        circle(&mut c.px, x, y, 41.0, INK);
        jewel(&mut c.px, stone, (x, y), 32.0);
    }

    panel(&mut c.px, 59.0, 812.0, 1082.0, 113.0, GREEN);
    c.center(
        if squads_enabled {
            "SOLO NOW. SQUADS FROM 19 DEC."
        } else {
            "EVERY PLAYER FOR THEMSELVES"
        },
        600.0,
        884.0,
        1040.0,
        55.0,
        INK,
    );
    panel(&mut c.px, 59.0, 946.0, 532.0, 162.0, mix(INK, GREEN, 0.20));
    panel(&mut c.px, 606.0, 946.0, 535.0, 162.0, mix(INK, GREEN, 0.20));
    c.text("10 DEC 2026", 91.0, 1020.0, 466.0, 62.0, PAPER);
    c.text("Launch  /  19:30 IST", 93.0, 1075.0, 466.0, 36.0, GREEN);
    c.text("1 JAN 2027", 638.0, 1020.0, 466.0, 62.0, PAPER);
    c.text("Results  /  00:00 IST", 640.0, 1075.0, 466.0, 36.0, GREEN);
}

fn stones(c: &mut Canvas, squads_enabled: bool) {
    glow(&mut c.px, 605.0, 343.0, 406.0, BLUE, 113);
    panel(&mut c.px, 60.0, 224.0, 1080.0, 189.0, mix(INK, BLUE, 0.14));
    for (i, stone) in Stone::ALL.into_iter().enumerate() {
        let x = 143.0 + i as f32 * 182.0;
        jewel(&mut c.px, stone, (x, 316.0), 53.0);
        let label = stone
            .name()
            .split_once(' ')
            .map_or(stone.name(), |(first, _)| first);
        c.center(label, x, 390.0, 149.0, 32.0, mix(PAPER, stone.rgb(), 0.30));
    }
    for (i, (amount, label)) in [
        ("+50", "Claim"),
        ("+75", "Steal"),
        ("+15", "Hold / Stone / day"),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 61.0 + i as f32 * 365.0;
        panel(&mut c.px, x, 436.0, 348.0, 138.0, mix(INK, BLUE, 0.21));
        c.title(amount, x + 17.0, 518.0, 312.0, 75.0, BLUE);
        c.text(label, x + 23.0, 555.0, 301.0, 32.0, PAPER);
    }
    let sections = [
        (
            "HUNT & CLASH",
            "Solve a drop riddle to claim a Stone. All six held? Win a trivia token to Clash for one.",
        ),
        (
            "CLASH LIMITS",
            if squads_enabled {
                "A Clash lasts 3 min. Start 3 per IST day. Wait 1 h to retry a holder's Stone. Squadmates are safe."
            } else {
                "A Clash lasts 3 min. Start 3 per IST day. Wait 1 h to retry a holder's Stone."
            },
        ),
    ];
    for (i, (label, description)) in sections.into_iter().enumerate() {
        let y = 596.0 + i as f32 * 175.0;
        panel(&mut c.px, 61.0, y, 1078.0, 160.0, mix(INK, BLUE, 0.16));
        c.text(label, 91.0, y + 52.0, 1014.0, 40.0, BLUE);
        c.paragraph(description, (91.0, y + 102.0), 1006.0, 35.0, 2, PAPER);
    }
    panel(&mut c.px, 61.0, 946.0, 1078.0, 162.0, mix(INK, GOLD, 0.29));
    burst(&mut c.px, 195.0, 1020.0, 117.0, 66.0, GOLD);
    c.title_center("SNAP!", 193.0, 1042.0, 185.0, 57.0, GOLD);
    c.text(
        "ALL SIX  /  +300 & SNAPPER",
        328.0,
        1002.0,
        775.0,
        43.0,
        GOLD,
    );
    c.paragraph(
        "Free every captured channel. The Stones drop again over about 24 h.",
        (329.0, 1052.0),
        763.0,
        35.0,
        2,
        PAPER,
    );
}

fn raids(c: &mut Canvas, _: bool) {
    glow(&mut c.px, 844.0, 386.0, 414.0, RED, 157);
    burst(&mut c.px, 788.0, 420.0, 373.0, 229.0, mix(INK, RED, 0.56));
    raid::doom(&mut c.px, (533.0, 210.0), 0.87, RED, false);
    for (x, y, r) in [
        (603.0, 254.0, 16.0),
        (1027.0, 243.0, 25.0),
        (1081.0, 465.0, 14.0),
    ] {
        spark(&mut c.px, x, y, r, mix(RED, PAPER, 0.60));
    }
    let label = [(62.0, 231.0), (536.0, 244.0), (495.0, 508.0), (61.0, 525.0)];
    poly(&mut c.px, &label, mix(INK, RED, 0.24), 7.0);
    dots(&mut c.px, 79.0, 248.0, 408.0, 230.0, RED);
    c.title("3 A DAY", 88.0, 339.0, 421.0, 89.0, RED);
    c.text("Tap Hit or Power Move.", 88.0, 403.0, 413.0, 36.0, PAPER);
    c.text("Power Move gets a boost", 88.0, 449.0, 379.0, 30.0, PAPER);
    c.text("from active VC or chat.", 88.0, 485.0, 379.0, 30.0, PAPER);

    panel(&mut c.px, 61.0, 551.0, 1078.0, 114.0, mix(INK, RED, 0.19));
    c.text("DOOM'S HP", 86.0, 592.0, 405.0, 29.0, PAPER);
    rect(&mut c.px, 86.0, 609.0, 1028.0, 34.0, INK);
    rect(&mut c.px, 91.0, 614.0, 863.0, 24.0, RED);
    for x in (145..1100).step_by(46) {
        line(
            &mut c.px,
            &[(x as f32, 614.0), (x as f32 - 10.0, 638.0)],
            mix(INK, RED, 0.76),
            2.0,
        );
    }

    for (i, (amount, kind, accent)) in [
        ("150", "Damage pts cap", GOLD),
        ("+60", "Win / hitter", GREEN),
        ("+20", "Loss / hitter", RED),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 61.0 + i as f32 * 365.0;
        panel(&mut c.px, x, 685.0, 348.0, 142.0, mix(INK, accent, 0.20));
        c.title(amount, x + 20.0, 772.0, 304.0, 77.0, accent);
        c.text(kind, x + 24.0, 809.0, 305.0, 30.0, PAPER);
    }
    panel(&mut c.px, 61.0, 854.0, 1078.0, 252.0, mix(INK, RED, 0.17));
    c.text("LOSE", 91.0, 911.0, 380.0, 41.0, RED);
    c.paragraph(
        "Doom takes a channel.",
        (91.0, 963.0),
        485.0,
        36.0,
        2,
        PAPER,
    );
    c.text("WIN", 598.0, 911.0, 465.0, 41.0, GREEN);
    c.paragraph(
        "Free a captured channel. +50 per hitter if freed.",
        (598.0, 963.0),
        503.0,
        36.0,
        2,
        PAPER,
    );
    line(
        &mut c.px,
        &[(91.0, 1035.0), (1103.0, 1035.0)],
        mix(INK, RED, 0.50),
        3.0,
    );
    c.text(
        "Every hit still lowers Doom's HP.",
        91.0,
        1082.0,
        983.0,
        35.0,
        MUTED,
    );
}

fn mystery(c: &mut Canvas, _: bool) {
    panel(&mut c.px, 60.0, 224.0, 1080.0, 145.0, mix(INK, LILAC, 0.26));
    c.title("FACE DOWN. FIRST TAP WINS.", 85.0, 290.0, 1005.0, 62.0, LILAC);
    c.text(
        "Grab in 2 min. 1 grab / 30 min. Hold up to 3.",
        89.0,
        341.0,
        1016.0,
        43.0,
        PAPER,
    );
    let descriptions = [
        "Trap! Lose 25 points. Everyone sees the flip.",
        "Keep your Stones safe for 6 hours.",
        "Cancel one incoming Clash.",
        "Your next Clash rival lags 5 seconds.",
        "Replay a Clash you lose with a new question.",
    ];
    for (i, (joker, description)) in Joker::ALL.into_iter().zip(descriptions).enumerate() {
        let y = 391.0 + i as f32 * 125.0;
        let accent = jokers::accent(joker);
        panel(&mut c.px, 60.0, y, 1080.0, 111.0, mix(INK, accent, 0.17));
        circle(&mut c.px, 125.0, y + 56.0, 48.0, mix(INK, accent, 0.40));
        jokers::illustration(&mut c.px, joker, (72.0, y + 2.0), 0.35);
        c.text(
            joker.name(),
            200.0,
            y + 47.0,
            900.0,
            44.0,
            mix(accent, PAPER, 0.28),
        );
        c.text(description, 201.0, y + 89.0, 895.0, 35.0, PAPER);
    }
    c.center(
        "EACH HAS A 20% CHANCE  /  GOOD CARDS +10",
        600.0,
        1091.0,
        1065.0,
        40.0,
        LILAC,
    );
}

fn final_battle(c: &mut Canvas, _: bool) {
    glow(&mut c.px, 839.0, 463.0, 408.0, RED, 164);
    burst(&mut c.px, 829.0, 470.0, 325.0, 229.0, mix(INK, RED, 0.60));
    raid::doom(&mut c.px, (486.0, 219.0), 0.98, RED, false);
    for (x, y, radius) in [
        (589.0, 288.0, 20.0),
        (1047.0, 265.0, 28.0),
        (1096.0, 438.0, 20.0),
    ] {
        spark(&mut c.px, x, y, radius, GOLD);
    }

    panel(&mut c.px, 61.0, 260.0, 454.0, 226.0, mix(INK, GOLD, 0.24));
    c.title("31 DEC", 87.0, 362.0, 404.0, 103.0, GOLD);
    c.text("23:00 IST", 91.0, 446.0, 400.0, 60.0, PAPER);

    panel(&mut c.px, 61.0, 677.0, 1078.0, 166.0, mix(INK, RED, 0.29));
    c.title("×2", 84.0, 802.0, 206.0, 110.0, RED);
    c.text("DAMAGE POINTS", 295.0, 747.0, 805.0, 50.0, PAPER);
    c.text("Up to 500 points per player.", 298.0, 805.0, 799.0, 39.0, PAPER);

    panel(&mut c.px, 61.0, 863.0, 1078.0, 245.0, mix(INK, GOLD, 0.22));
    c.text("MIDNIGHT IST", 88.0, 929.0, 1009.0, 46.0, GOLD);
    c.title("RESULTS & TITLES", 85.0, 1010.0, 1019.0, 79.0, PAPER);
    c.text("MVP, Doom Slayer, Snapper and more.", 89.0, 1071.0, 1012.0, 37.0, GOLD);
}

fn squads(c: &mut Canvas, _: bool) {
    glow(&mut c.px, 830.0, 383.0, 357.0, GOLD, 143);
    burst(&mut c.px, 850.0, 392.0, 269.0, 176.0, mix(INK, GOLD, 0.67));
    crew(&mut c.px, (674.0, 397.0), TEAL, 0.91);
    crew(&mut c.px, (1023.0, 397.0), RED, 0.91);
    crew(&mut c.px, (848.0, 386.0), GOLD, 1.18);
    for (x, y, radius) in [
        (684.0, 252.0, 18.0),
        (1047.0, 244.0, 22.0),
        (1102.0, 501.0, 19.0),
    ] {
        spark(&mut c.px, x, y, radius, PAPER);
    }
    panel(&mut c.px, 61.0, 241.0, 498.0, 282.0, mix(INK, GOLD, 0.25));
    c.title("19 DEC", 87.0, 344.0, 449.0, 102.0, GOLD);
    c.text("MAKE A SQUAD", 92.0, 405.0, 430.0, 49.0, PAPER);
    c.text("Up to 5 in a squad.", 93.0, 470.0, 414.0, 38.0, GOLD);

    panel(&mut c.px, 61.0, 564.0, 1078.0, 111.0, mix(INK, GOLD, 0.20));
    c.text("COMBO", 87.0, 632.0, 244.0, 48.0, GOLD);
    c.text(
        "Squadmates hit within 10 s for +10% damage.",
        300.0,
        631.0,
        805.0,
        35.0,
        PAPER,
    );

    panel(&mut c.px, 61.0, 700.0, 1078.0, 270.0, mix(INK, RED, 0.18));
    rect(&mut c.px, 67.0, 721.0, 8.0, 225.0, RED);
    c.text("31 DEC  /  23:00 IST", 91.0, 766.0, 1002.0, 42.0, RED);
    c.title("FINAL BATTLE", 86.0, 865.0, 990.0, 107.0, RED);
    c.text(
        "Damage ×2, up to 500 each. Winning squad +300.",
        91.0,
        933.0,
        1009.0,
        41.0,
        PAPER,
    );
    panel(&mut c.px, 61.0, 990.0, 1078.0, 118.0, mix(INK, GOLD, 0.22));
    c.text(
        "MIDNIGHT  /  RESULTS & TITLES",
        87.0,
        1044.0,
        1013.0,
        45.0,
        GOLD,
    );
    c.text(
        "MVP, Doom Slayer, Snapper and more.",
        89.0,
        1084.0,
        1012.0,
        34.0,
        PAPER,
    );
}

fn crew(px: &mut Pixmap, (x, y): (f32, f32), accent: Rgb, scale: f32) {
    let at = |dx, dy| (x + dx * scale, y + dy * scale);
    circle(px, x, y, 105.0 * scale, INK);
    circle(px, x, y, 96.0 * scale, accent);
    circle(px, x, y, 85.0 * scale, mix(INK, accent, 0.25));
    circle(px, x, y - 23.0 * scale, 34.0 * scale, PAPER);
    poly(
        px,
        &[
            at(-56.0, 52.0),
            at(-39.0, 25.0),
            at(-21.0, 14.0),
            at(21.0, 14.0),
            at(40.0, 25.0),
            at(55.0, 52.0),
            at(35.0, 70.0),
            at(-36.0, 70.0),
        ],
        mix(accent, PAPER, 0.65),
        5.0,
    );
    line(
        px,
        &[at(-25.0, -32.0), at(25.0, -32.0)],
        mix(INK, accent, 0.33),
        7.0,
    );
}

fn points(c: &mut Canvas, squads_enabled: bool) {
    panel(&mut c.px, 60.0, 219.0, 1080.0, 419.0, mix(INK, TEAL, 0.15));
    let rows = [
        ("Raid damage", "up to 150"),
        ("Raid outcome", "+60 / +20"),
        ("Liberate", "+50"),
        ("Claim Stone", "+50"),
        ("Steal Stone", "+75"),
        ("Hold Stone / day", "+15"),
        ("Good Joker", "+10"),
        ("Huang trap", "-25"),
        ("Snap", "+300"),
        ("Final dmg ×2", "up to 500"),
        ("Squad win", "+300 squad"),
    ];
    let ((left, right), row_step) = if squads_enabled {
        (rows.split_at(6), 62.0)
    } else {
        (rows[..rows.len() - 1].split_at(5), 74.0)
    };
    line(
        &mut c.px,
        &[(601.0, 242.0), (601.0, 612.0)],
        mix(INK, TEAL, 0.56),
        3.0,
    );
    for (col, rows) in [left, right].into_iter().enumerate() {
        let x = 84.0 + col as f32 * 546.0;
        for (i, &(label, amount)) in rows.iter().enumerate() {
            let y = 277.0 + i as f32 * row_step;
            let color = if amount.starts_with('-') { RED } else { TEAL };
            c.text(label, x, y, 322.0, 34.0, PAPER);
            c.right(amount, x + 484.0, y, 178.0, 32.0, color);
            line(
                &mut c.px,
                &[(x, y + 17.0), (x + 484.0, y + 17.0)],
                mix(INK, TEAL, 0.34),
                2.0,
            );
        }
    }
    panel(&mut c.px, 60.0, 660.0, 1080.0, 237.0, mix(INK, TEAL, 0.23));
    c.text("DAILY CAP", 87.0, 728.0, 549.0, 52.0, PAPER);
    c.right("600", 1108.0, 738.0, 350.0, 85.0, TEAL);
    for i in 0..6 {
        rect(
            &mut c.px,
            89.0 + i as f32 * 171.0,
            760.0,
            158.0,
            22.0,
            mix(TEAL, PAPER, i as f32 * 0.07),
        );
    }
    c.text(
        "Per person. Resets at midnight IST.",
        89.0,
        828.0,
        1018.0,
        35.0,
        PAPER,
    );
    c.text(
        "Final and Snap sit outside the daily cap.",
        89.0,
        870.0,
        1018.0,
        34.0,
        MUTED,
    );

    panel(&mut c.px, 60.0, 918.0, 1080.0, 156.0, mix(INK, GOLD, 0.22));
    shield(&mut c.px, (140.0, 992.0));
    c.text(
        "SPOILER SHIELD  /  FROM 18 DEC",
        211.0,
        978.0,
        898.0,
        44.0,
        GOLD,
    );
    c.text(
        "Tag plot talk or use a spoiler room.",
        212.0,
        1035.0,
        888.0,
        38.0,
        PAPER,
    );
    c.center(
        "LIVE STANDINGS  /  DOOMSDAY TAB IN /STATS",
        600.0,
        1135.0,
        1068.0,
        36.0,
        TEAL,
    );
}

fn shield(px: &mut Pixmap, (x, y): (f32, f32)) {
    let outer = [
        (x - 47.0, y - 43.0),
        (x, y - 57.0),
        (x + 47.0, y - 43.0),
        (x + 42.0, y + 23.0),
        (x, y + 57.0),
        (x - 42.0, y + 23.0),
    ];
    poly(px, &outer, GOLD, 6.0);
    let inner = outer.map(|(px, py)| (x + (px - x) * 0.75, y + (py - y) * 0.75));
    poly(px, &inner, mix(INK, RED, 0.62), 0.0);
    line(px, &[(x, y - 24.0), (x, y + 7.0)], PAPER, 9.0);
    circle(px, x, y + 23.0, 5.0, PAPER);
}
