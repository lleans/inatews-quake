use serde_json::{Value, json};

use super::*;
use crate::time::{HOUR, MINUTE};

const PLACES: &[u8] = include_bytes!("../../tests/samples/ioc-stations.json");
const SENSORS: &[u8] = include_bytes!("../../tests/samples/ioc-sensors.json");

/// Shortly after the samples were saved.
pub fn now() -> Ms {
    parse_utc("2026-12-26 10:00:00").unwrap()
}

pub fn sample() -> Vec<Gauge> {
    join(places(PLACES).unwrap(), sensors(SENSORS).unwrap(), 0).unwrap()
}

struct Quake(Ms);

impl Placed for Quake {
    fn at(&self) -> (Ms, f64, f64) {
        (self.0, 0.0, 120.0)
    }
}

/// On the equator, this many degrees east of the quake. One degree is 111 km.
fn gauge(code: &str, degrees: f64, sensors: &[(&str, Ms)]) -> Gauge {
    Gauge {
        code: code.into(),
        name: format!("Port of {code}"),
        lat: 0.0,
        lon: 120.0 + degrees,
        sensors: sensors
            .iter()
            .map(|(sensor, at)| (sensor.to_string(), *at))
            .collect(),
    }
}

/// `measured`: where BMKG has gauges, in degrees east of the quake.
fn shown(all: &[Gauge], quake: Ms, measured: &[f64]) -> Vec<String> {
    let measured = measured.iter().map(|degrees| (0.0, 120.0 + degrees));
    around(all, &Quake(quake), measured, now())
        .into_iter()
        .map(|g| g.code)
        .collect()
}

fn changed(body: &[u8], change: impl Fn(&mut Value)) -> Vec<u8> {
    let mut rows: Vec<Value> = serde_json::from_slice(body).unwrap();
    rows.iter_mut().for_each(change);
    serde_json::to_vec(&rows).unwrap()
}

#[test]
fn names_places_and_sensors() {
    let all = sample();
    assert_eq!(all.len(), 42);
    let bitung = all.iter().find(|g| g.code == "bitu").unwrap();
    assert_eq!(
        (bitung.name.as_str(), bitung.lat, bitung.lon),
        ("Bitung", 1.439, 125.19)
    );
    assert_eq!(
        bitung.sensors.keys().collect::<Vec<_>>(),
        ["prs", "rad", "ras"],
        "and no battery"
    );
    let beo = all.iter().find(|g| g.code == "BETSI").unwrap();
    assert_eq!(beo.name, "Port of Beo, North Sulawesi");
}

#[test]
fn only_what_measures_the_height_of_the_sea_and_has_sent() {
    let row = |sensor: &str, units: Value, last: Value| json!({ "code": "bitu", "sensortype": sensor, "units": units, "lasttime": last, "lastvalue": "x" });
    let read = |row: Value| {
        let rows = serde_json::to_vec(&[row]).unwrap();
        sensors(&rows).unwrap().remove("bitu")
    };
    let last = "2026-12-26 09:59:00";
    let sent = BTreeMap::from([("rad".to_string(), now() - MINUTE)]);
    assert_eq!(read(row("rad", json!("M"), json!(last))), Some(sent));
    assert!(read(row("ra2", json!("F"), json!(last))).is_some());
    for (sensor, units, last) in [
        ("bat", json!("V"), json!(last)),
        ("prt", json!("M"), json!(last)),
        ("prte", json!("M"), json!(last)),
        ("rad", Value::Null, json!(last)),
        ("rad", json!("M"), Value::Null),
        ("rad", json!("M"), json!("never")),
        ("<b>", json!("M"), json!(last)),
    ] {
        assert_eq!(read(row(sensor, units, last)), None, "{sensor}");
    }
}

#[test]
fn a_gauge_works_that_has_sent_since_the_quake_or_lately() {
    let all = |days: i64| [gauge("one", 1.0, &[("rad", now() - days * DAY)])];
    let (recent, old) = (now() - HOUR, now() - 90 * DAY);
    assert_eq!(shown(&all(29), recent, &[]), ["one"]);
    assert!(shown(&all(30), recent, &[]).is_empty());
    assert_eq!(shown(&all(89), old, &[]), ["one"]);
    assert!(shown(&all(91), old, &[]).is_empty());
}

#[test]
fn those_that_bmkg_measured_with_and_the_one_nearest_to_the_quake() {
    let at = |code: &str, degrees: f64| gauge(code, degrees, &[("rad", now())]);
    // 0.02 degrees are 2.2 km, 0.03 are 3.3
    let all = [
        at("far", 9.0),
        at("next", 5.02),
        at("near", 1.0),
        at("other", 7.0),
    ];
    assert_eq!(shown(&all, now(), &[9.0, 5.0, 7.03]), ["near", "next", "far"]);
    assert_eq!(shown(&all, now(), &[]), ["near"]);
    assert_eq!(shown(&all, now(), &[1.0, 1.01]), ["near"], "once");
    // two in one harbour: the nearer one
    let harbour = [at("a", 5.02), at("b", 5.01), at("near", 1.0)];
    assert_eq!(shown(&harbour, now(), &[5.0]), ["near", "b"]);
    assert!(shown(&[], now(), &[5.0]).is_empty());
}

#[test]
fn radar_before_pressure_before_the_rest_and_none_that_is_broken() {
    let sensors = [
        ("bub", now()),
        ("prs", now()),
        ("flt", now() - 40 * DAY),
        ("rad", now()),
        ("aqu", now()),
    ];
    let open = around(
        &[gauge("one", 1.0, &sensors)],
        &Quake(now()),
        std::iter::empty(),
        now(),
    );
    assert_eq!(open[0].sensors, ["rad", "prs", "aqu", "bub"]);
    assert_eq!((open[0].name.as_str(), open[0].lon), ("Port of one", 121.0));
}

#[test]
fn a_gauge_needs_a_place_and_a_sensor() {
    let without = |list: &[u8], key: &str| {
        changed(list, |row| {
            if row[key] == "bitu" {
                row[key] = json!("elsewhere");
            }
        })
    };
    let count = |places_from: &[u8], sensors_from: &[u8]| {
        let all = join(places(places_from).unwrap(), sensors(sensors_from).unwrap(), 0).unwrap();
        all.iter().filter(|g| g.code == "bitu").count()
    };
    assert_eq!(count(PLACES, SENSORS), 1);
    assert_eq!(count(&without(PLACES, "Code"), SENSORS), 0);
    assert_eq!(count(PLACES, &without(SENSORS, "code")), 0);
    // nameless
    let nameless = changed(PLACES, |row| row["Location"] = Value::Null);
    let all = join(places(&nameless).unwrap(), sensors(SENSORS).unwrap(), 0).unwrap();
    assert!(all.iter().all(|g| g.name == g.code));
}

#[test]
fn a_bad_list_is_refused() {
    let half = |had| join(places(PLACES).unwrap(), sensors(SENSORS).unwrap(), had).map(|all| all.len());
    assert_eq!(half(84), Ok(42));
    assert_eq!(half(85), Err(Bad::Shrunk));
    assert_eq!(
        join(BTreeMap::new(), sensors(SENSORS).unwrap(), 0),
        Err(Bad::NoRecords)
    );

    for body in ["", "<html>", "{}", "[", "null", "[1,2"] {
        assert_eq!(places(body.as_bytes()).err(), Some(Bad::Unreadable), "{body}");
        assert_eq!(sensors(body.as_bytes()).err(), Some(Bad::Unreadable), "{body}");
    }
    assert_eq!(places(b"[]").err(), Some(Bad::NoRecords));
    let renamed = changed(PLACES, |row| row["Lat"] = json!("1.44"));
    assert_eq!(
        places(&renamed).err(),
        Some(Bad::MostlyBroken),
        "numbers are texts now"
    );
    let renamed = changed(SENSORS, |row| row["sensortype"] = Value::Null);
    assert_eq!(sensors(&renamed).err(), Some(Bad::MostlyBroken));
    let nowhere = changed(PLACES, |row| row["Lat"] = json!(91));
    assert_eq!(places(&nowhere).err(), Some(Bad::MostlyBroken));
    for end in (0..SENSORS.len()).step_by(61) {
        let _ = (sensors(&SENSORS[..end]), places(&SENSORS[..end]));
    }
}

#[test]
fn what_is_stored_is_read_again() {
    let all = sample();
    let stored: Vec<Gauge> = serde_json::from_str(&serde_json::to_string(&all).unwrap()).unwrap();
    assert_eq!(stored, all);
}
