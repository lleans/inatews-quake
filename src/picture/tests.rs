use super::*;
use crate::model::PlaceLang;
use crate::time::parse_utc;
use crate::water::tests::{FIRST, SECOND};

fn quake(lat: f64, lon: f64, place: &str) -> Quake {
    let time = parse_utc("2026-12-22T09:30:16.535Z").unwrap();
    Quake {
        id: "bmg2026yzik".into(),
        bmg_id: None,
        wib_ids: Vec::new(),
        time,
        lat,
        lon,
        depth: Some(48.0),
        mag: Some(5.1),
        place: place.into(),
        place_lang: PlaceLang::En,
        reviewed: None,
        phases: None,
        felt: None,
        tsunami: None,
        first_seen: time,
        updated_at: time,
    }
}

fn stations() -> Vec<Station> {
    crate::feeds::stations(include_bytes!("../../tests/samples/sensor_seismic.json")).unwrap()
}

/// `PICTURES=/some/folder cargo test picture` also writes them out, to look at.
#[test]
fn pictures_of_all_kinds_of_quakes() {
    let mut odd = quake(-2.0, 140.0, "42 km Tenggara Jayapura");
    (odd.place_lang, odd.mag, odd.depth) = (PlaceLang::Id, None, None);
    for (name, quake) in [
        ("sunda", quake(-6.261, 104.235, "Sunda Strait, Indonesia")),
        ("banda", quake(-7.309, 129.14, "Banda Sea")),
        (
            "papua",
            quake(-0.6, 133.2, "Near North Coast of West Papua, Indonesia"),
        ),
        ("south-of-java", quake(-11.9, 110.0, "South of Java, Indonesia")),
        ("kuril", quake(43.893, 147.637, "Kuril Islands")),
        (
            "fiji",
            quake(
                -17.0,
                -179.6,
                "Fiji Islands Region with a name that is far too long to fit on it",
            ),
        ),
        ("pole", quake(-89.9, 10.0, "")),
        ("odd", odd),
    ] {
        let png = draw(&quake, &[], &stations(), None).unwrap();
        assert_eq!(png.get(1..4), Some(&b"PNG"[..]));
        assert!(png.len() < 300_000, "{name}: {} bytes", png.len());
        if let Ok(folder) = std::env::var("PICTURES") {
            std::fs::write(format!("{folder}/{name}.png"), &png).unwrap();
        }
    }
}

#[test]
fn stations_stay_clear_of_the_words_and_of_each_other() {
    let map = Map::around(-6.261, 104.235);
    let all = stations_around(&map, (-6.261, 104.235), &stations());
    assert_eq!(all.len(), STATIONS);
    assert!(all.iter().all(|p| p.0 > 400.0 || p.1 > 230.0));
    assert!(stations_around(&Map::around(43.9, 147.6), (43.9, 147.6), &stations()).is_empty());
}

fn gauge(lat: f64, lon: f64, height: f64) -> TsunamiGauge {
    TsunamiGauge {
        name: "X".into(),
        lat,
        lon,
        height,
        at: None,
    }
}

/// The tsunami off Flores of 15 August 2026, from BMKG's own maps.
#[test]
fn a_tsunami_with_the_sea_and_what_was_measured() {
    let flores = quake(-8.41, 121.39, "Flores Region, Indonesia");
    let gauges = [
        gauge(-8.52, 121.85, 0.94),
        gauge(-5.55, 120.2, 0.54),
        gauge(-8.6, 122.3, 0.38),
        gauge(-8.49, 119.87, 0.36),
    ];
    for (name, number, maps, gauges) in [
        ("tsunami-first", Some("PD-1"), Some(FIRST), &[][..]),
        ("tsunami-raised", Some("PD-2"), Some(SECOND), &[]),
        ("tsunami-measured", Some("PD-3.2"), Some(SECOND), &gauges),
        ("tsunami-no-map", None, None, &gauges),
    ] {
        let wave = Wave {
            title: "Tsunami warning",
            number,
            sea: maps.map(|(height, arrival, at)| Sea::read(height, arrival, &[at]).unwrap()),
            gauges,
        };
        let png = draw(&flores, &[], &stations(), Some(&wave)).unwrap();
        assert!(png.len() < 600_000, "{name}: {} bytes", png.len());
        if let Ok(folder) = std::env::var("PICTURES") {
            std::fs::write(format!("{folder}/{name}.png"), &png).unwrap();
        }
    }
}

#[test]
fn the_sea_is_drawn_where_it_is_and_the_lines_stay_out_of_it() {
    let (height, arrival, at) = FIRST;
    let sea = Sea::read(height, arrival, &[at]).unwrap();
    let map = Map::of_sea(&sea, at.0, at.1).unwrap();
    let mut on = Pixmap::new(WIDTH as u32, HEIGHT as u32).unwrap();
    on.fill(color(0x05_05_06, 1.0));
    paint_sea(&mut on, &map, &sea);
    let blue = |lat, lon| {
        let (x, y) = map.near(lat, lon);
        on.pixel(x as u32, y as u32).unwrap().blue()
    };
    // north of the epicentre, further out, and south of Flores where nothing rises
    assert!(blue(-7.9, 121.4) > 120, "{}", blue(-7.9, 121.4));
    assert!((20..90).contains(&blue(-6.5, 119.5)), "{}", blue(-6.5, 119.5));
    assert_eq!(blue(-10.8, 121.4), 6);
    let quake = map.near(at.0, at.1);
    let chosen = stations_by_the_sea(&on, &map, quake, &stations());
    assert!((5..=STATIONS).contains(&chosen.len()), "{}", chosen.len());
    let all_north = |s: &Station| (s.lat > at.0).then(|| s.clone());
    let north: Vec<Station> = stations().iter().filter_map(all_north).collect();
    assert!(stations_by_the_sea(&on, &map, quake, &north).len() >= 3);
}

/// From BMKG's own list of one week.
#[test]
fn the_quakes_of_the_days_before() {
    let list = crate::feeds::quake_list(include_bytes!("../../tests/samples/gempaQL.json")).unwrap();
    let week: Vec<Quake> = list
        .into_iter()
        .map(|q| Quake {
            time: q.time,
            depth: q.depth,
            mag: q.mag,
            ..quake(q.lat, q.lon, "")
        })
        .collect();
    let mut newest = quake(-7.309, 129.14, "Banda Sea");
    newest.time = week.iter().map(|q| q.time).max().unwrap() + 5 * 60_000;
    let (days, older): (Vec<Quake>, Vec<Quake>) =
        week.into_iter().partition(|q| newest.time - q.time < BEFORE);
    let bare = draw(&newest, &[], &stations(), None).unwrap();
    let png = draw(&newest, &days, &stations(), None).unwrap();
    assert!(png.len() < 300_000 && png != bare, "{} bytes", png.len());
    assert!(!older.is_empty() && draw(&newest, &older, &stations(), None).unwrap() == bare);
    if let Ok(folder) = std::env::var("PICTURES") {
        std::fs::write(format!("{folder}/days-banda.png"), &png).unwrap();
        for (name, lat, lon, mag) in [
            ("days-flores", -8.41, 121.39, 2.3),
            ("days-sunda", -6.26, 104.2, 6.4),
            ("days-sulawesi", -1.1, 120.4, 4.0),
        ] {
            let (time, mag) = (newest.time, Some(mag));
            let png = draw(
                &Quake {
                    time,
                    mag,
                    ..quake(lat, lon, "Test")
                },
                &days,
                &stations(),
                None,
            );
            std::fs::write(format!("{folder}/{name}.png"), png.unwrap()).unwrap();
        }
    }
}
