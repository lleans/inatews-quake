use serde_json::Value;

use super::*;
use crate::testing::assert_same_json;
use crate::time::HOUR;

const STATIONS: &[u8] = include_bytes!("../../tests/samples/earthscope-stations.txt");
const NETWORKS: &[u8] = include_bytes!("../../tests/samples/earthscope-networks.xml");
const MEASURED: &[u8] = include_bytes!("../../tests/samples/earthscope-measured.csv");
const STREAMS: &[u8] = include_bytes!("../../tests/samples/earthscope-streams.txt");

fn at(text: &str) -> Ms {
    parse_utc(text).unwrap()
}

/// Shortly after the samples were saved.
fn now() -> Ms {
    at("2026-12-26 10:00:00")
}

fn filled() -> World {
    let mut world = World::default();
    world.renew(stations(STATIONS).unwrap()).unwrap();
    world.name(networks(NETWORKS).unwrap());
    world.saw(measured(MEASURED).unwrap(), now());
    world.saw(streams(STREAMS).unwrap(), now());
    world
}

fn own() -> Vec<Station> {
    #[derive(Deserialize)]
    struct Answer {
        stations: Vec<Station>,
    }
    let answer: Answer = serde_json::from_str(include_str!("../../tests/fixtures/stations.json")).unwrap();
    answer.stations
}

#[derive(Clone, Copy)]
struct Quake(Ms, f64, f64);

impl Placed for Quake {
    fn at(&self) -> (Ms, f64, f64) {
        (self.0, self.1, self.2)
    }
}

/// On the equator, three days ago.
const QUAKE: Quake = Quake(1_798_000_000_000, 0.0, 120.0);

/// Stations on the equator, this many degrees east of the quake. One degree is 111 km.
fn line(code: &str, degrees: f64) -> String {
    let lon = 120.0 + degrees;
    format!("{code}|0.0|{lon}|10.0|Somewhere|2010-01-01T00:00:00.0000|\n")
}

fn world(lines: &[(&str, f64)], seen: &[(&str, &str, Ms)]) -> World {
    let text: String = lines.iter().map(|(code, degrees)| line(code, *degrees)).collect();
    let mut world = World::default();
    world.renew(stations(text.as_bytes()).unwrap()).unwrap();
    let mut all = Seen::new();
    for (code, location, at) in seen {
        all.entry(code.replace('|', "."))
            .or_default()
            .insert(location.to_string(), *at);
    }
    world.saw(all, now());
    world
}

fn of_bmkg(code: &str, degrees: f64) -> Station {
    Station {
        code: code.into(),
        name: format!("BMKG's {code}"),
        lat: 0.0,
        lon: 120.0 + degrees,
        ..Station::default()
    }
}

fn around(world: &World, quake: &Quake, own: &[Station]) -> Seismographs {
    world.near(quake, own, now()).unwrap()
}

/// "+AU.XMI" gives public data, "-CMJI" does not.
fn shown(answer: &Seismographs) -> Vec<String> {
    let sign = |s: &Seismograph| if s.public_data { '+' } else { '-' };
    answer
        .stations
        .iter()
        .map(|s| format!("{}{}", sign(s), s.code))
        .collect()
}

#[test]
fn same_as_the_fixture_made_by_another_program() {
    let quakes: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/seismographs.json")).unwrap();
    let (world, own) = (filled(), own());
    assert_eq!(quakes.len(), 9);
    for (id, expected) in quakes {
        let number = |key: &str| expected[key].as_f64().unwrap();
        let quake = Quake(
            at(expected["time"].as_str().unwrap()),
            number("lat"),
            number("lon"),
        );
        let got = serde_json::to_value(around(&world, &quake, &own)).unwrap();
        println!("{id}");
        assert_same_json(&got, &expected["seismographs"]);
    }
}

#[test]
fn a_station_gives_data_that_has_sent_since_the_quake_or_lately() {
    let recent = Quake(now() - HOUR, 0.0, 120.0);
    let old = Quake(now() - 90 * DAY, 0.0, 120.0);
    let last = |days: i64| world(&[("AA|ONE", 1.0)], &[("AA|ONE", "00", now() - days * DAY)]);
    let gives = |days: i64, quake: &Quake| around(&last(days), quake, &[]).stations[0].public_data;
    assert!(gives(0, &recent) && gives(29, &recent));
    assert!(!gives(30, &recent), "it stopped a month ago");
    assert!(gives(89, &old), "but after this quake");
    assert!(!gives(91, &old));
    // one that never sent anything
    let lines = [("AA|ONE", 1.0), ("AA|TWO", 2.0)];
    let silent = around(&world(&lines, &[("AA|TWO", "", now())]), &recent, &[]);
    assert_eq!(shown(&silent), ["-AA.ONE", "+AA.TWO"]);
    assert_eq!(silent.stations[0].location, None);
}

#[test]
fn a_station_that_is_younger_than_the_quake_recorded_nothing_of_it() {
    let lines = [line("AA|OLD", 2.0), line("AA|NEW", 1.0).replace("2010", "2026")].concat();
    let mut world = World::default();
    world.renew(stations(lines.as_bytes()).unwrap()).unwrap();
    let sent = |code: &str| (code.to_string(), [(String::new(), now())].into());
    world.saw([sent("AA.OLD"), sent("AA.NEW")].into(), now());
    let before = Quake(at("2025-06-01 00:00:00"), 0.0, 120.0);
    let since = Quake(at("2026-06-01 00:00:00"), 0.0, 120.0);
    assert_eq!(shown(&around(&world, &before, &[])), ["+AA.OLD"]);
    assert_eq!(shown(&around(&world, &since, &[])), ["+AA.NEW", "+AA.OLD"]);
}

#[test]
fn the_nearest_sixteen_that_give_and_three_that_do_not() {
    let codes: Vec<String> = (1..=30).map(|i| format!("AA|S{i:02}")).collect();
    let lines: Vec<(&str, f64)> = (1..)
        .zip(&codes)
        .map(|(i, code)| (code.as_str(), f64::from(i)))
        .collect();
    // every second one gives data
    let seen: Vec<_> = codes
        .iter()
        .skip(1)
        .step_by(2)
        .map(|code| (code.as_str(), "", now()))
        .collect();
    let got = shown(&around(&world(&lines, &seen), &QUAKE, &[of_bmkg("OWN", 2.5)]));
    let (giving, silent): (Vec<_>, Vec<_>) = got.iter().partition(|s| s.starts_with('+'));
    assert_eq!(silent, ["-AA.S01", "-OWN", "-AA.S03"]);
    assert_eq!(giving.len(), 15, "there are no more");
    assert_eq!(
        got[..5],
        ["-AA.S01", "+AA.S02", "-OWN", "-AA.S03", "+AA.S04"],
        "all by distance"
    );

    let all: Vec<_> = codes.iter().map(|code| (code.as_str(), "", now())).collect();
    let got = shown(&around(&world(&lines, &all), &QUAKE, &[]));
    assert_eq!((got.len(), got[15].as_str()), (16, "+AA.S16"));
}

#[test]
fn of_stations_side_by_side_the_nearest() {
    // 0.2 degrees are 22 km, 0.25 are 28
    let near = |second: f64| {
        let lines = [("AA|ONE", 1.0), ("AA|TWO", second), ("AA|SIX", 6.0)];
        let seen = lines.map(|(code, _)| (code, "", now()));
        shown(&around(&world(&lines, &seen), &QUAKE, &[]))
    };
    assert_eq!(near(1.2), ["+AA.ONE", "+AA.SIX"]);
    assert_eq!(near(1.25), ["+AA.ONE", "+AA.TWO", "+AA.SIX"]);
    // one that gives data goes before one that does not, also when that is nearer
    let lines = [("AA|ONE", 1.0), ("AA|TWO", 1.1)];
    let world = world(&lines, &[("AA|TWO", "", now())]);
    assert_eq!(shown(&around(&world, &QUAKE, &[])), ["+AA.TWO"]);
}

#[test]
fn no_station_from_where_the_first_wave_is_too_weak() {
    let lines = [("AA|ONE", 49.9), ("AA|TWO", 50.1)];
    let seen = lines.map(|(code, _)| (code, "", now()));
    let own = [of_bmkg("OWN", -50.1)];
    assert_eq!(shown(&around(&world(&lines, &seen), &QUAKE, &own)), ["+AA.ONE"]);
}

#[test]
fn an_instrument_in_both_lists_counts_once() {
    let (twin, far) = ([of_bmkg("KAPI", 1.01)], [of_bmkg("KAPI", 1.5)]);
    let open = world(&[("II|KAPI", 1.0)], &[("II|KAPI", "00", now())]);
    let silent = world(&[("II|KAPI", 1.0), ("AA|ONE", 5.0)], &[("AA|ONE", "", now())]);
    // open when it gives data, and BMKG's when it does not
    assert_eq!(shown(&around(&open, &QUAKE, &twin)), ["+II.KAPI"]);
    assert_eq!(shown(&around(&silent, &QUAKE, &twin)), ["-KAPI", "+AA.ONE"]);
    // the same code 55 km away is another one
    assert_eq!(shown(&around(&open, &QUAKE, &far)), ["+II.KAPI", "-KAPI"]);
    // the real one
    let kappang = own().into_iter().find(|s| s.code == "KAPI").unwrap();
    let beside = Quake(now() - HOUR, kappang.lat, kappang.lon);
    let got = shown(&around(&filled(), &beside, &own()));
    assert_eq!(got[0], "+II.KAPI");
    assert!(!got.contains(&"-KAPI".to_string()));
}

#[test]
fn a_doubtful_station_is_not_shown() {
    let world = world(&[("AA|ONE", 5.0)], &[("AA|ONE", "", now())]);
    let mut own = [of_bmkg("OWN", 1.0)];
    assert_eq!(shown(&around(&world, &QUAKE, &own)), ["-OWN", "+AA.ONE"]);
    own[0].doubtful = true;
    assert_eq!(shown(&around(&world, &QUAKE, &own)), ["+AA.ONE"]);
}

#[test]
fn nothing_is_called_closed_before_it_is_known() {
    let known = |world: &World| world.near(&QUAKE, &own(), now()).is_some();
    assert!(!known(&World::default()), "no list of stations");
    let mut world = World::default();
    world.renew(stations(STATIONS).unwrap()).unwrap();
    assert!(!known(&world), "nobody has said which of them send data");
    // either of the two that say it will do, and it holds when a new list of stations comes
    for says in [measured(MEASURED), streams(STREAMS)] {
        let mut world: World = serde_json::from_str(&serde_json::to_string(&world).unwrap()).unwrap();
        world.saw(says.unwrap(), now());
        assert!(known(&world));
        world.renew(stations(STATIONS).unwrap()).unwrap();
        assert!(known(&world));
    }
}

#[test]
fn of_several_instruments_the_first_that_still_sends() {
    let location = |seen: &[(&str, &str, Ms)]| {
        let answer = around(&world(&[("AA|ONE", 1.0)], seen), &QUAKE, &[]);
        answer.stations[0].location.clone().unwrap()
    };
    let (today, before) = (now() - HOUR, now() - 5 * DAY);
    assert_eq!(
        location(&[("AA|ONE", "10", today), ("AA|ONE", "00", today)]),
        "00"
    );
    assert_eq!(
        location(&[("AA|ONE", "10", today), ("AA|ONE", "00", before)]),
        "10"
    );
    assert_eq!(location(&[("AA|ONE", "", today), ("AA|ONE", "00", today)]), "");
}

#[test]
fn a_new_list_keeps_what_is_known_about_the_data() {
    let mut world = filled();
    let all = world.stations.clone();
    let renewed = |world: &mut World, list: Vec<Open>| world.renew(list);
    renewed(&mut world, stations(STATIONS).unwrap()).unwrap();
    assert_eq!(world.stations, all);
    // a new station is there at once, one that is not listed any more is gone
    let text = String::from_utf8(STATIONS.to_vec()).unwrap();
    let text = text.replace("AU|XMI|", "AU|NEWI|");
    renewed(&mut world, stations(text.as_bytes()).unwrap()).unwrap();
    let codes = |code: &str| world.stations.iter().filter(|s| s.code == code).count();
    assert_eq!((codes("AU.NEWI"), codes("AU.XMI")), (1, 0));
    // half a list is none, and changes nothing
    let few = all.iter().take(all.len() / 2 - 1).cloned().collect();
    let before = world.stations.clone();
    assert_eq!(renewed(&mut world, few), Err(Bad::Shrunk));
    assert_eq!(world.stations, before);
}

#[test]
fn a_clock_in_the_future_does_not_count_for_longer() {
    let mut world = world(&[("AA|ONE", 1.0)], &[("AA|ONE", "", now() + 900 * DAY)]);
    assert_eq!(world.stations[0].last_seen(), Some(now()));
    // and an older word does not take back a newer one
    let old = Seen::from([("AA.ONE".to_string(), [(String::new(), now() - 9 * DAY)].into())]);
    world.saw(old, now());
    assert_eq!(world.stations[0].last_seen(), Some(now()));
}

#[test]
fn what_is_stored_is_read_again() {
    let world = filled();
    let stored: World = serde_json::from_str(&serde_json::to_string(&world).unwrap()).unwrap();
    assert_eq!(
        (stored.stations, stored.networks),
        (world.stations, world.networks)
    );
}

#[test]
fn rows_without_a_station_are_left_out() {
    let good = line("AA|ONE", 1.0);
    let read = |rows: &[&str]| stations(rows.concat().as_bytes()).map(|all| all.len());
    assert_eq!(read(&["#Network | Station\n", &good, "\n"]), Ok(1));
    for bad in ["", "<html>", "#only a heading\n", "AA|ONE\n", "|||||||\n"] {
        assert!(read(&[bad]).is_err(), "{bad}");
    }
    for (from, to) in [
        ("|0.0|", "|91|"),
        ("|0.0|", "|NaN|"),
        ("AA|", "A A|"),
        ("ONE|", "<ONE>|"),
        ("2010-", "x-"),
    ] {
        assert!(read(&[&good.replacen(from, to, 1)]).is_err(), "{to}");
    }
    let wild = stations(good.replace("|10.0|", "|1e9|").as_bytes()).unwrap();
    assert_eq!(wild[0].elevation, None);
    // a code that was given again
    let moved = line("AA|ONE", 3.0).replace("2010", "2020");
    let list = stations([moved, good].concat().as_bytes()).unwrap();
    assert_eq!((list.len(), list[0].lon), (1, 123.0));
}

#[test]
fn rubbish_from_the_other_lists() {
    for bad in [
        "",
        "<html></html>",
        "\"a\",\"b\"",
        "FDSN:",
        "FDSN:AA_ONE__B_H_Z/MSEED x y",
        "\"1\",\"A.B.C\",\"\",\"\"",
    ] {
        assert!(measured(bad.as_bytes()).is_err(), "{bad}");
        assert!(streams(bad.as_bytes()).is_err(), "{bad}");
        assert!(networks(bad.as_bytes()).is_err(), "{bad}");
    }
    // no data that day is no data
    let row = "\"0.000\",\"AI.BELA.04.BHZ.M\",\"2026/12/20 00:00:00\",\"2026/12/20 23:59:59\",\"\"\n";
    assert!(measured(row.as_bytes()).is_err());
    assert_eq!(
        measured(row.replace("\"0.000", "\"0.001").as_bytes())
            .unwrap()
            .len(),
        1
    );
    // bytes that are no text, and every cut of a good answer
    assert!(streams(&[0xff; 100]).is_err());
    for body in [MEASURED, STREAMS, NETWORKS, STATIONS] {
        for end in (0..body.len()).step_by(61) {
            let body = &body[..end];
            let _ = (measured(body), streams(body), networks(body), stations(body));
        }
    }
}

#[test]
fn names_as_one_would_write_them() {
    for (site, name) in [
        ("GEOFON/BMKG Station Jajag, Java", "Jajag, Java"),
        ("GEOFON/IA Station Sanana, Indonesia", "Sanana, Indonesia"),
        ("CHRISTMAS ISLAND", "Christmas Island"),
        ("Christmas Island", "Christmas Island"),
        ("AMUNDSEN-SCOTT, SOUTH POLE", "Amundsen-Scott, South Pole"),
        (
            "Hyderabad, Andhra Pradesh, India.",
            "Hyderabad, Andhra Pradesh, India",
        ),
        ("Nenen Station, NT", "Nenen Station, NT"),
        ("  two   spaces ", "two spaces"),
        ("Davao_City_Port", "Davao City Port"),
        (
            "Northwest, Korovin Volcano, Alaska",
            "Northwest Korovin Volcano, Alaska",
        ),
        ("SOUTH, SOME PEAK", "South Some Peak"),
        ("North Pole, Alaska", "North Pole, Alaska"),
        ("Northwest", "Northwest"),
        ("BHM", "ONE"),
        ("RAEWYN1", "ONE"),
        ("", "ONE"),
        ("???", "ONE"),
    ] {
        assert_eq!(readable(site, "ONE"), name, "{site}");
    }
    let long = line("AA|ONE", 1.0).replace("Somewhere", &"é".repeat(5000));
    assert_eq!(stations(long.as_bytes()).unwrap()[0].name.chars().count(), 200);
}

#[test]
fn names_and_dois_of_networks() {
    let all = networks(NETWORKS).unwrap();
    assert_eq!(all["AU"].name, "Australian National Seismograph Network");
    let xml = |network: &str| format!("<FDSNStationXML xmlns=\"http://x\">{network}</FDSNStationXML>");
    let one = |inside: &str| {
        let network = xml(&format!("<Network code=\"AA\">{inside}</Network>"));
        networks(network.as_bytes()).map(|all| all["AA"].clone())
    };
    let doi = |doi: &str| {
        let inside = format!("<Description>A</Description><Identifier type=\"DOI\">{doi}</Identifier>");
        one(&inside).unwrap().doi
    };
    assert_eq!(doi(" 10.7914/SN/AA "), Some("10.7914/SN/AA".into()));
    for bad in ["", "javascript:alert(1)", "10.1/a b", "https://doi.org/10.1/a"] {
        assert_eq!(doi(bad), None, "{bad}");
    }
    let name = |name: &str| one(&format!("<Description>{name}</Description>")).map(|n| n.name);
    assert_eq!(
        name("Erebus Backbone Network (EBN)"),
        Ok("Erebus Backbone Network".into())
    );
    assert_eq!(name("Net (one) and (two)"), Ok("Net (one) and".into()));
    assert_eq!(name(" "), Err(Bad::NoRecords), "one without a name is of no use");
}

#[test]
fn addresses() {
    assert!(url("station", "text", now()).ends_with(
        "/fdsnws/station/1/query?level=station&channel=BHZ&format=text&includerestricted=false&endafter=2026-12-26"
    ));
    assert!(measured_url(now()).ends_with("&timewindow=2026-12-20T00:00:00,2026-12-21T00:00:00&nodata=404"));
}
