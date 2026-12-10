use std::{path::PathBuf, time::Instant};

use tiny_skia::Pixmap;

use super::canvas::{INK, PAPER, circle, line, mix, poly, rect};
use super::{
    Joker, Person, RULE_PAGES, SquadBadge, Stone, banner, card_back, card_reveal, finale,
    member_card, member_inventory, raid, raid_result, rules, snap, spoiler_notice, squads_open,
    stone_claimed, stone_clash, stone_drop, takeover,
};

struct Preview {
    name: &'static str,
    size: (u32, u32),
    png: Option<Vec<u8>>,
    elapsed: std::time::Duration,
}

fn sample_avatar(accent: [u8; 3], skin: [u8; 3], glasses: bool) -> Vec<u8> {
    let mut px = Pixmap::new(192, 192).expect("sample avatar canvas");
    rect(&mut px, 0.0, 0.0, 192.0, 192.0, mix(INK, accent, 0.65));
    circle(&mut px, 108.0, 77.0, 62.0, mix(accent, PAPER, 0.49));
    poly(
        &mut px,
        &[
            (16.0, 192.0),
            (43.0, 149.0),
            (76.0, 134.0),
            (116.0, 134.0),
            (149.0, 149.0),
            (176.0, 192.0),
        ],
        mix(INK, accent, 0.40),
        5.0,
    );
    poly(
        &mut px,
        &[
            (77.0, 114.0),
            (111.0, 113.0),
            (113.0, 141.0),
            (98.0, 162.0),
            (76.0, 141.0),
        ],
        mix(INK, skin, 0.82),
        4.0,
    );
    let profile = [
        (57.0, 77.0),
        (64.0, 53.0),
        (105.0, 43.0),
        (128.0, 62.0),
        (141.0, 100.0),
        (133.0, 124.0),
        (113.0, 145.0),
        (87.0, 139.0),
        (62.0, 113.0),
    ];
    poly(&mut px, &profile, skin, 5.0);
    poly(
        &mut px,
        &[
            (52.0, 101.0),
            (46.0, 71.0),
            (56.0, 49.0),
            (77.0, 34.0),
            (108.0, 35.0),
            (136.0, 51.0),
            (131.0, 76.0),
            (112.0, 65.0),
            (99.0, 67.0),
            (77.0, 87.0),
            (68.0, 112.0),
        ],
        INK,
        4.0,
    );
    line(&mut px, &[(98.0, 119.0), (113.0, 121.0), (125.0, 115.0)], INK, 3.0);
    if glasses {
        for (x, y) in [(95.0, 90.0), (125.0, 89.0)] {
            circle(&mut px, x, y, 13.5, INK);
            circle(&mut px, x, y, 8.5, mix(accent, PAPER, 0.30));
        }
        line(&mut px, &[(104.0, 89.0), (114.0, 89.0)], INK, 4.0);
    } else {
        circle(&mut px, 97.0, 93.0, 3.8, INK);
        circle(&mut px, 123.0, 91.0, 3.8, INK);
    }
    px.encode_png().expect("sample avatar PNG")
}

fn samples(mut render: impl FnMut(Preview)) {
    let chai = SquadBadge {
        name: "Chai Patrol".into(),
        colour: [255, 185, 97],
    };
    let samosas = SquadBadge {
        name: "Space Samosas".into(),
        colour: [83, 221, 200],
    };
    let station = SquadBadge {
        name: "आधी रात · Space Station".into(),
        colour: [213, 146, 255],
    };
    let squads = [
        (chai.clone(), 27_255),
        (samosas.clone(), 26_104),
        (station.clone(), 23_640),
        (
            SquadBadge {
                name: "Pocket Nebula".into(),
                colour: [255, 141, 172],
            },
            21_980,
        ),
    ];
    let a = Person {
        name: "Naina.exe 🪩".into(),
        avatar: Some(sample_avatar([211, 90, 155], [220, 144, 101], true)),
        squad: Some(chai),
    };
    let b = Person {
        name: "KabirOnChai ☕".into(),
        avatar: Some(sample_avatar([55, 168, 183], [176, 109, 73], false)),
        squad: None,
    };
    let c = Person {
        name: "तारा | Midnight Samosa Collector 🦸🏽‍♀️ 🌌".into(),
        avatar: None,
        squad: Some(samosas),
    };
    let long = Person {
        name: "मीरा · 夜空の冒険者 · The Supreme Midnight Samosa Collector 🧑🏽‍🚀🛰️🪐".repeat(3),
        avatar: Some(sample_avatar([153, 106, 247], [236, 175, 124], true)),
        squad: Some(station),
    };
    let solo = [
        (b.clone(), 21_856),
        (c.clone(), 10_806),
        (a.clone(), 7_440),
        (long.clone(), 7_440),
    ];
    let hitters = [
        (b.clone(), 3_420),
        (a.clone(), 2_950),
        (c.clone(), 1_610),
        (long.clone(), 922),
    ];
    let holders = [
        (Stone::Space, Some(b.clone())),
        (Stone::Mind, Some(a.clone())),
        (Stone::Reality, None),
        (Stone::Power, Some(long.clone())),
        (Stone::Time, Some(c.clone())),
        (Stone::Soul, None),
    ];
    let titles = [
        ("Doomslayer".to_string(), b.clone()),
        ("Stonekeeper".to_string(), a.clone()),
        ("Last Stand".to_string(), c.clone()),
        ("Spoiler Sentinel".to_string(), long.clone()),
        ("Clash Champion".to_string(), b.clone()),
        ("The Comeback Kid".to_string(), c.clone()),
    ];

    let mut capture = |name, size, make: &dyn Fn() -> Option<Vec<u8>>| {
        let start = Instant::now();
        let png = make();
        render(Preview {
            name,
            size,
            png,
            elapsed: start.elapsed(),
        });
    };
    capture("01-banner", (1200, 500), &|| {
        banner("DOOMSDAY", "THE HUNT BEGINS", [104, 216, 157])
    });
    capture("02-squads-open", (1200, 690), &|| squads_open(5));
    capture("03-member-solo", (1000, 1000), &|| member_card(&b, 0, 0, &[]));
    capture("04-member-squad-long-name", (1000, 1000), &|| {
        member_card(&long, 21_856, 1, &Stone::ALL)
    });
    capture("05-stone-drop", (1200, 700), &|| {
        stone_drop(
            Stone::Space,
            "I can go around the world without leaving my corner. What am I? 🌍",
            617,
        )
    });
    capture("06-stone-claimed", (1200, 700), &|| stone_claimed(Stone::Mind, &a));
    capture("07-stone-clash-long-name", (1200, 700), &|| {
        stone_clash(Stone::Power, &long, &b)
    });
    capture("08-raid-100", (1200, 900), &|| {
        raid(24_000, 24_000, "20:40 IST", &[], false)
    });
    capture("09-raid-45", (1200, 900), &|| {
        raid(10_800, 24_000, "08:24 left", &hitters, false)
    });
    capture("10-raid-05", (1200, 900), &|| {
        raid(1_200, 24_000, "00:29 left", &hitters, false)
    });
    capture("11-final-battle", (1200, 900), &|| {
        raid(54_000, 120_000, "23:59 IST", &hitters, true)
    });
    capture("12-raid-won", (1200, 900), &|| {
        raid_result(true, 24_000, &hitters, None)
    });
    capture("13-raid-lost", (1200, 900), &|| {
        raid_result(false, 18_820, &hitters, Some("#midnight-chai"))
    });
    capture("14-takeover", (1200, 500), &|| takeover("#midnight-chai"));
    capture("15-spoiler", (1000, 400), &|| spoiler_notice(&c));
    capture("16-standings", (1200, 1407), &|| finale::standings(&solo, Some(&squads), &holders));
    capture("17-finale", (1200, 1500), &|| finale::finale(&solo, Some(&squads), &titles));
    capture("18-standings-solo", (1200, 894), &|| finale::standings(&solo[..1], None, &[]));
    capture("19-finale-empty", (1200, 1500), &|| finale::finale(&[], None, &[]));
    capture("20-release-banner", (1200, 500), &|| {
        banner("RELEASE DAY", "SPOILER SHIELD UP", [228, 170, 86])
    });
    capture("21-release-banner-shield-off", (1200, 500), &|| {
        banner("RELEASE DAY", "KEEP PLOT TALK TAGGED", [228, 170, 86])
    });
    for (i, name) in [
        "22-rules-launch",
        "23-rules-stones",
        "24-rules-raids",
        "25-rules-jokers",
        "26-rules-final",
        "27-rules-points",
    ]
    .into_iter()
    .enumerate()
    {
        capture(name, (1200, 1200), &|| rules::rules(i + 1, false));
    }
    for (page, name) in [
        (1, "22-rules-launch-squads-on"),
        (2, "23-rules-stones-squads-on"),
        (5, "26-rules-squads"),
        (6, "27-rules-points-squads-on"),
    ] {
        capture(name, (1200, 1200), &|| rules::rules(page, true));
    }
    capture("28-joker-back", (1000, 1000), &|| card_back(120));
    for (joker, name) in Joker::ALL.into_iter().zip([
        "29-joker-huang",
        "30-joker-chai",
        "31-joker-mummy",
        "32-joker-jio",
        "33-joker-restart",
    ]) {
        capture(name, (1000, 1000), &|| card_reveal(joker, &long));
    }
    capture("34-snap", (1200, 900), &|| snap(&long));
    capture("35-member-inventory", (1000, 1144), &|| {
        member_inventory(&long, 542, 15, &Stone::ALL[..3], &Joker::ALL[2..], true)
    });
}

#[test]
fn doomsday_art_cards_encode_at_contract_sizes() {
    assert!(rules(0).is_none());
    assert!(rules(RULE_PAGES + 1).is_none());
    samples(|Preview { name, size, png, .. }| {
        let png = png.unwrap_or_else(|| panic!("{name}: card returned no PNG"));
        let pixmap = Pixmap::decode_png(&png).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((pixmap.width(), pixmap.height()), size, "{name}");
        let pixels = pixmap.pixels();
        assert!(pixels.iter().any(|pixel| *pixel != pixels[0]), "{name}: flat canvas");
    });
}

/// DD_ART_OUT=/path/to/previews cargo test --offline doomsday_art_preview -- --ignored
#[test]
#[ignore]
fn doomsday_art_preview() {
    let dir = PathBuf::from(std::env::var_os("DD_ART_OUT").expect("set DD_ART_OUT to the preview directory"));
    std::fs::create_dir_all(&dir).expect("create the preview directory");
    let logger = tracing_subscriber::fmt()
        .with_test_writer()
        .without_time()
        .with_target(false)
        .finish();
    tracing::subscriber::with_default(logger, || {
        samples(|Preview { name, png, elapsed, .. }| {
            let path = dir.join(format!("{name}.png"));
            let png = png.unwrap_or_else(|| panic!("{name}: card returned no PNG"));
            std::fs::write(&path, png).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            tracing::info!(file = %path.display(), ?elapsed, "rendered Doomsday preview");
        });
    });
}
