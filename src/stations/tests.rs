use super::*;
use crate::feeds::stations;
use crate::registry::{Reader, tests::SAMPLE};
use crate::time::{DAY, parse_utc};

/// The places of 34 stations that BMKG's file has wrong. A table in the code put them right until December 2026.
#[expect(clippy::approx_constant, reason = "-3.14 is a latitude")]
const WRONG_IN_THE_FILE: [(&str, f64, f64); 34] = [
    // from GFZ, which runs these with BMKG
    ("BBJI", -7.4626, 107.65),
    ("BNDI", -4.5224, 129.9045),
    ("PLAI", -8.8275, 117.7765),
    // from BMKG's reviewed lists
    ("ARMI", -5.775, 134.219),
    ("BBCI", 1.158, 121.436),
    ("BESM", 4.152, 96.325),
    ("BLSM", -3.14, 102.807),
    ("BOSM", -4.859, 104.021),
    ("DBNFM", -8.424, 118.595),
    ("GESM", 4.842, 96.128),
    ("GHMI", -0.356, 127.88),
    ("GUJM", -7.172, 111.203),
    ("KGCM", 0.64, 122.852),
    ("LHSM", -4.178, 103.574),
    ("LISM", 4.479, 96.787),
    ("LLSM", -5.6, 104.809),
    ("LPCM", -3.501, 119.538),
    ("LPSM", -1.708, 100.72),
    ("MTSM", -4.479, 103.506),
    ("NBMI", -3.851, 126.7),
    ("PKCI", -4.351, 122.344),
    ("PLSM", 1.54, 99.646),
    ("POCI", -1.42, 120.657),
    ("PWJI", -8.022, 111.804),
    ("RKCM", -2.94, 121.581),
    ("RMSM", -2.623, 102.762),
    ("RRSI", 0.841, 100.346),
    ("SIJM", -7.41, 112.761),
    ("SISM", 4.608, 96.729),
    ("SLSM", -0.831, 100.653),
    ("TBMCM", 0.714, 124.59),
    ("TMSM", -2.7, 101.446),
    ("UKCM", -3.857, 122.043),
    ("WKCM", -3.826, 121.299),
];

/// When BMKG uploaded the file of the sample.
fn uploaded() -> Ms {
    parse_utc("2022-02-27 08:12:23").unwrap()
}

fn file() -> Vec<Station> {
    stations(include_bytes!("../../tests/samples/sensor_seismic.json")).unwrap()
}

/// All that BMKG's lists of 2023 to December 2026 say.
fn listed() -> Entries {
    let entry = |line: &str| {
        let cells: Vec<&str> = line.split('\t').collect();
        let entry = Entry {
            name: cells[4].into(),
            lat: cells[2].parse().unwrap(),
            lon: cells[3].parse().unwrap(),
            since: parse_utc(&format!("{} 00:00:00", cells[1])).unwrap(),
        };
        (cells[0].to_string(), entry)
    };
    let text = include_str!("../../tests/samples/listed-stations.tsv");
    text.lines().map(entry).collect()
}

fn registry() -> Entries {
    let mut reader = Reader::new(parse_utc("2026-12-26 10:00:00").unwrap());
    reader.read(SAMPLE).unwrap();
    reader.finish().unwrap()
}

fn filled() -> Stations {
    let mut s = Stations::default();
    s.renew_registry(registry()).unwrap();
    s.renew_file(file(), uploaded()).unwrap();
    s
}

fn find<'a>(list: &'a [Station], code: &str) -> &'a Station {
    list.iter().find(|s| s.code == code).unwrap()
}

fn all(s: &Stations) -> Vec<Station> {
    s.all(&listed()).unwrap()
}

#[test]
fn same_as_the_fixture_made_by_another_program() {
    #[derive(Deserialize)]
    struct Answer {
        stations: Vec<Station>,
    }
    let fixture = include_str!("../../tests/fixtures/stations.json");
    let expected: Answer = serde_json::from_str(fixture).unwrap();
    let got = all(&filled());
    for (a, b) in got.iter().zip(&expected.stations) {
        assert_eq!(a, b);
    }
    assert_eq!((got.len(), expected.stations.len()), (732, 732));
}

#[test]
fn every_place_that_a_table_put_right_is_right_without_it() {
    let (file, got) = (file(), all(&filled()));
    for (code, lat, lon) in WRONG_IN_THE_FILE {
        let off = |s: &Station| km((s.lat, s.lon), (lat, lon));
        assert!(off(find(&file, code)) > 8.0, "{code} is wrong in the file");
        assert!(
            off(find(&got, code)) < 2.0,
            "{code} is {} km off",
            off(find(&got, code))
        );
    }
    // and the three that were wrong with it: ISC's registry knows one, the others are marked
    let cigeulis = find(&got, "CGJI");
    assert_eq!(
        (cigeulis.lat, cigeulis.lon, cigeulis.doubtful),
        (-6.6134, 105.69, false)
    );
    let doubtful: Vec<&str> = got
        .iter()
        .filter(|s| s.doubtful)
        .map(|s| s.code.as_str())
        .collect();
    assert_eq!(doubtful, ["PTSN", "RTJN"]);
}

#[test]
fn one_code_can_belong_to_two_stations() {
    let s = filled();
    let got = all(&s);
    let place = |s: &Station| (s.lat, s.lon);
    // Sukakarya in Aceh at BMKG, Soroako on Sulawesi in the registry
    assert_eq!(place(find(&got, "SKSI")), place(find(&file(), "SKSI")));
    assert!(
        km(
            place(find(&got, "SKSI")),
            (s.registry["SKSI"].lat, s.registry["SKSI"].lon)
        ) > 3000.0
    );
    // one that BMKG does not have in its file of 2022 although it was open then is none of BMKG's
    let older = s.registry.iter().find(|(code, r)| {
        let unknown = !s.file.contains_key(*code) && !listed().contains_key(*code);
        unknown && r.since < uploaded()
    });
    assert!(!got.iter().any(|s| s.code == *older.unwrap().0));
}

#[test]
fn a_name_from_whoever_has_one_or_else_the_code() {
    let mut s = filled();
    assert_eq!(find(&all(&s), "TOTSI").name, "TOTSI");
    s.registry.get_mut("TOTSI").unwrap().name = "Toili, Banggai, Sulawesi Tengah".into();
    assert_eq!(find(&all(&s), "TOTSI").name, "Toili, Banggai, Sulawesi Tengah");
    s.file.get_mut("AAI").unwrap().name = String::new();
    assert_eq!(find(&all(&s), "AAI").name, listed()["AAI"].name);
}

/// The file as BMKG may upload it years from now.
fn after(change: impl FnOnce(&mut Vec<Station>)) -> (Vec<Station>, Vec<Station>) {
    let mut s = filled();
    let before = all(&s);
    let mut list = file();
    change(&mut list);
    s.renew_file(list, uploaded() + 1500 * DAY + 400 * DAY).unwrap();
    let after = all(&s);
    (before, after)
}

fn station(code: &str, name: &str, lat: f64, lon: f64) -> Station {
    Station {
        code: code.into(),
        name: name.into(),
        lat,
        lon,
        ..Station::default()
    }
}

#[test]
fn a_line_added_to_the_file_brings_no_old_mistake_back() {
    let (before, mut after) = after(|list| list.push(station("NEWI", "Baru", -1.0, 120.0)));
    let new = after.iter().position(|s| s.code == "NEWI").unwrap();
    assert_eq!(after.remove(new), station("NEWI", "Baru", -1.0, 120.0));
    assert_eq!(before, after);
}

#[test]
fn a_station_that_was_missing_from_one_file_is_no_news() {
    let mut s = filled();
    let before = all(&s);
    let without = file().into_iter().filter(|s| s.code != "LPSM").collect();
    s.renew_file(without, uploaded() + 1900 * DAY).unwrap();
    // the object can be made anew in between
    let mut s: Stations = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    s.renew_file(file(), uploaded() + 1901 * DAY).unwrap();
    assert_eq!(
        find(&all(&s), "LPSM"),
        find(&before, "LPSM"),
        "a list put it right long ago"
    );
    assert_eq!(all(&s), before);
}

#[test]
fn a_station_known_from_a_list_or_the_registry_enters_the_file() {
    let (before, after) = after(|list| {
        list.push(station("MLMMI", "Malili", -2.6, 121.1));
        list.push(station("TOTSI", "Toili", -1.4, 122.4));
    });
    for code in ["MLMMI", "TOTSI"] {
        assert_ne!(find(&before, code), find(&after, code));
    }
    assert_eq!(find(&after, "MLMMI"), &station("MLMMI", "Malili", -2.6, 121.1));
    assert_eq!(find(&after, "TOTSI"), &station("TOTSI", "Toili", -1.4, 122.4));
}

#[test]
fn what_bmkg_moves_in_the_file_is_news_until_a_list_says_otherwise() {
    let moved = |list: &mut Vec<Station>| {
        let mut to = |code: &str, lat: f64, lon: f64| {
            let s = list.iter_mut().find(|s| s.code == code).unwrap();
            (s.lat, s.lon) = (lat, lon);
        };
        to("LPSM", -1.75, 100.75); // to another place than the lists have
        to("AAI", -3.6872, 128.1944); // by a few metres
    };
    let (_, got) = after(moved);
    assert_eq!((find(&got, "LPSM").lat, find(&got, "LPSM").lon), (-1.75, 100.75));
    assert_eq!(find(&got, "AAI").lat, listed()["AAI"].lat, "that is no news");

    let mut s = filled();
    let mut list = file();
    moved(&mut list);
    s.renew_file(list, uploaded() + 400 * DAY).unwrap();
    let mut listed = listed();
    let entry = listed.get_mut("LPSM").unwrap();
    assert!(entry.since > uploaded() + 400 * DAY);
    entry.lat = -1.9;
    assert_eq!(find(&s.all(&listed).unwrap(), "LPSM").lat, -1.9);
}

#[test]
fn a_doubt_ends_when_somebody_knows_better() {
    let marked = |s: &Stations, listed: &Entries| find(&s.all(listed).unwrap(), "RTJN").doubtful;
    let (s, listed) = (filled(), listed());
    assert!(marked(&s, &listed));
    // a new list has it in Probolinggo
    let mut better = listed.clone();
    (
        better.get_mut("RTJN").unwrap().lat,
        better.get_mut("RTJN").unwrap().lon,
    ) = (-7.75, 113.21);
    assert!(!marked(&s, &better));
    // the registry gets it
    let mut s = filled();
    let entry = Entry {
        lat: -7.75,
        lon: 113.21,
        ..listed["RTJN"].clone()
    };
    s.registry.insert("RTJN".into(), entry);
    assert!(!marked(&s, &listed));
    // BMKG's file has it in the same place: two that agree
    let mut s = filled();
    let mut twice = file();
    twice.push(station("RTJN", "Kantor BPBD Kota Probolinggo", -7.55, 112.23));
    s.renew_file(twice, uploaded() + DAY).unwrap();
    assert!(!marked(&s, &listed));
    // without a registry nobody can say who is right
    let mut s = Stations::default();
    s.renew_file(file(), uploaded()).unwrap();
    assert!(!s.all(&listed).unwrap().iter().any(|s| s.doubtful));
}

#[test]
fn a_shorter_list_does_not_take_the_place_of_a_longer_one() {
    let mut s = filled();
    let half: Vec<Station> = file().into_iter().take(205).collect();
    assert_eq!(s.renew_file(half, uploaded() + DAY), Err(Bad::Shrunk));
    let few: Entries = registry().into_iter().take(200).collect();
    assert_eq!(s.renew_registry(few), Err(Bad::Shrunk));
    assert_eq!(all(&s), all(&filled()));
}

#[test]
fn nothing_is_said_before_bmkgs_file_is_here() {
    let mut s = Stations::default();
    s.renew_registry(registry()).unwrap();
    assert!(s.all(&listed()).is_none());
}

#[test]
fn what_is_stored_is_read_again() {
    let s = filled();
    let stored: Stations = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(all(&stored), all(&s));
}
