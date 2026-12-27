//! Reading BMKG's feed files. A bad record is skipped; a file that is mostly bad is refused whole. The lists of other
//! services go by the same rules.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::model::{Alert, Station};
use crate::parse::{
    is_bmg_id, is_code, is_wib_id, leading_num, non_empty, num, on_earth, round, short_place, squeeze,
};
use crate::time::{Ms, parse_utc, parse_wib, parse_wib_sent};
use crate::tsunami::Warning;

/// Why a file that arrived was not used.
#[derive(Debug, PartialEq, Eq)]
pub enum Bad {
    Unreadable,
    NoRecords,
    MostlyBroken,
    /// Less than half as long as the last good one.
    Shrunk,
}

/// One quake of BMKG's inner (SeisComP) system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inner {
    pub id: String,
    pub time: Ms,
    pub lat: f64,
    pub lon: f64,
    pub depth: Option<f64>,
    pub mag: Option<f64>,
    pub place: String,
    pub reviewed: Option<bool>,
    pub phases: Option<u32>,
}

/// One alert message, with the numbers needed to join it to a quake.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRecord {
    pub time: Ms,
    pub lat: f64,
    pub lon: f64,
    pub depth: Option<f64>,
    pub mag: Option<f64>,
    pub alert: Alert,
}

fn magnitude(v: f64) -> Option<f64> {
    (-2.0..=10.0).contains(&v).then(|| round(v, 1))
}

fn depth_km(v: f64) -> Option<f64> {
    (-10.0..=1000.0).contains(&v).then(|| round(v, 1))
}

/// Text of a JSON string or number. BMKG has published ids and magnitudes as both.
fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Parses each record of a list on its own, so one that is broken costs one record.
pub fn records<'a, R: Deserialize<'a>, T>(
    all: &[&'a RawValue],
    read: impl Fn(R) -> Option<T>,
) -> Result<Vec<T>, Bad> {
    let good = all
        .iter()
        .filter_map(|raw| read(serde_json::from_str(raw.get()).ok()?))
        .collect();
    keep_if_sound(good, all.len())
}

fn features<T>(body: &[u8], read: impl Fn(&Value) -> Option<T>) -> Result<Vec<T>, Bad> {
    #[derive(Deserialize)]
    struct Collection<'a> {
        #[serde(borrow)]
        features: Vec<&'a RawValue>,
    }
    let file: Collection = serde_json::from_slice(body).map_err(|_| Bad::Unreadable)?;
    records(&file.features, |feature: Value| read(&feature))
}

/// `good` are those of `total` records that could be read.
pub fn keep_if_sound<T>(good: Vec<T>, total: usize) -> Result<Vec<T>, Bad> {
    if total == 0 {
        Err(Bad::NoRecords)
    } else if good.len() * 2 < total {
        Err(Bad::MostlyBroken)
    } else {
        Ok(good)
    }
}

/// Lists of stations grow. One with `new` entries only takes the place of one with `old` when it is not much shorter.
pub fn long_enough(new: usize, old: usize) -> Result<(), Bad> {
    if new * 2 < old { Err(Bad::Shrunk) } else { Ok(()) }
}

/// `[lon, lat, 1]`, as strings.
fn position(feature: &Value, decimals: i32) -> Option<(f64, f64)> {
    let pair = feature.get("geometry")?.get("coordinates")?;
    let number = |at: usize| num(&text(pair.get(at)));
    on_earth(number(1)?, number(0)?, decimals)
}

/// `katalog_gempa.json`, BMKG's catalogue of damaging quakes: the alert ids it names. Quakes before
/// 2022 have other ids there.
pub fn catalogue_ids(body: &[u8]) -> Result<Vec<String>, Bad> {
    let ids = features(body, |feature| {
        let id = text(feature.get("properties")?.get("id_event"));
        Some(
            id.strip_prefix("rsk")
                .filter(|id| is_wib_id(id))
                .map(str::to_string),
        )
    })?;
    Ok(ids.into_iter().flatten().collect())
}

/// `lastQL.json`, `gempaQL.json` and `3mgempaQL.json`.
pub fn quake_list(body: &[u8]) -> Result<Vec<Inner>, Bad> {
    features(body, |feature| {
        let p = feature.get("properties")?;
        let id = text(p.get("id"));
        let (lat, lon) = position(feature, 3)?;
        Some(Inner {
            time: parse_utc(&text(p.get("time")))?,
            id: is_bmg_id(&id).then_some(id)?,
            lat,
            lon,
            depth: num(&text(p.get("depth"))).and_then(depth_km),
            mag: num(&text(p.get("mag"))).and_then(magnitude),
            place: short_place(squeeze(&text(p.get("place")))),
            reviewed: match text(p.get("status")).as_str() {
                "M" => Some(true),
                "A" => Some(false),
                _ => None,
            },
            phases: text(p.get("fase")).parse().ok(),
        })
    })
}

/// `sensor_seismic.json`. A station without a name there has an empty one.
pub fn stations(body: &[u8]) -> Result<Vec<Station>, Bad> {
    features(body, |feature| {
        let p = feature.get("properties")?;
        let (lat, lon) = position(feature, 4)?;
        Some(Station {
            code: Some(text(p.get("id"))).filter(|code| is_code(code))?,
            name: short_place(squeeze(&text(p.get("stakeholder")))),
            lat,
            lon,
            ..Station::default()
        })
    })
}

/// `5.35 LS` is south, `104.65 BT` is east; the text itself has no sign.
fn signed(raw: &str, negative: &str) -> Option<f64> {
    let value = leading_num(raw)?;
    let flip = raw.to_ascii_uppercase().contains(negative);
    Some(if flip { -value.abs() } else { value })
}

/// Builds an alert from named fields, which JSON and XML spell the same way.
fn alert(field: impl Fn(&str) -> String) -> Option<AlertRecord> {
    let wib_id = field("eventid");
    let point = field("coordinates");
    let pair = point
        .split_once(',')
        .and_then(|(lon, lat)| Some((num(lat)?, num(lon)?)));
    let (lat, lon) = match pair {
        Some(pair) => pair,
        None => (
            signed(&field("latitude"), "LS")?,
            signed(&field("longitude"), "BB")?,
        ),
    };
    let (lat, lon) = on_earth(lat, lon, 3)?;
    Some(AlertRecord {
        time: parse_wib(&field("date"), &field("time"))?,
        lat,
        lon,
        depth: leading_num(&field("depth")).and_then(depth_km),
        mag: num(&field("magnitude")).and_then(magnitude),
        alert: Alert {
            wib_id: is_wib_id(&wib_id).then_some(wib_id)?,
            subject: field("subject"),
            headline: field("headline"),
            description: field("description"),
            instructions: ["instruction", "instruction1", "instruction2", "instruction3"]
                .iter()
                .filter_map(|name| non_empty(field(name)))
                .collect(),
            // the page shows it where a quake has no place name
            area: short_place(field("area")),
            potential: non_empty(field("potential")),
            felt: non_empty(field("felt")),
            sent_at: parse_wib_sent(&field("timesent")),
        },
    })
}

/// `datagempa.json`: the newest alert, with an empty `Warning` unless it is about a tsunami. `Ok(None)` for a test
/// message (`status` is not `Actual`).
pub fn newest_alert(body: &[u8]) -> Result<Option<(AlertRecord, Warning)>, Bad> {
    let file: Value = serde_json::from_slice(body).map_err(|_| Bad::Unreadable)?;
    let info = file.get("info").ok_or(Bad::NoRecords)?;
    match text(file.get("status")).as_str() {
        "Actual" => {}
        "" => return Err(Bad::NoRecords),
        _ => return Ok(None),
    }
    let field = |name: &str| match name {
        "coordinates" => text(info.get("point").and_then(|p| p.get(name))),
        _ => text(info.get(name)),
    };
    let rows = |name| {
        let rows = match info.get(name) {
            Some(Value::Array(rows)) => rows.as_slice(),
            Some(one @ Value::Object(_)) => std::slice::from_ref(one),
            _ => &[],
        };
        rows.iter().map(|row| |name: &str| text(row.get(name)))
    };
    let record = alert(field).ok_or(Bad::MostlyBroken)?;
    let warning = Warning::read(field, rows("wzarea"), rows("obsarea"));
    Ok(Some((record, warning)))
}

/// `last30event.xml` and `last30feltevent.xml` (CAP 1.2).
pub fn alert_list(body: &[u8]) -> Result<Vec<AlertRecord>, Bad> {
    alerts(body, |_, record| record)
}

/// `last30tsunamievent.xml`: the same format, with warning zones, gauges and maps.
pub fn tsunami_list(body: &[u8]) -> Result<Vec<(AlertRecord, Warning)>, Bad> {
    alerts(body, |info, record| {
        let rows = |name: &'static str| {
            info.children()
                .filter(move |n| n.has_tag_name_local(name))
                .map(|row| move |name: &str| child(row, name))
        };
        let warning = Warning::read(|name| child(info, name), rows("wzarea"), rows("obsarea"));
        (record, warning)
    })
}

/// The text of a child, or an empty one.
pub fn child(node: roxmltree::Node, name: &str) -> String {
    node.children()
        .find(|n| n.tag_name().name() == name)
        .and_then(|n| n.text())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Reads every `info` of a CAP file; `finish` can add what only this file has.
fn alerts<T>(body: &[u8], finish: impl Fn(roxmltree::Node, AlertRecord) -> T) -> Result<Vec<T>, Bad> {
    let body = std::str::from_utf8(body).map_err(|_| Bad::Unreadable)?;
    let doc = roxmltree::Document::parse(body).map_err(|_| Bad::Unreadable)?;
    let root = doc.root_element();
    if child(root, "status") != "Actual" {
        return Err(Bad::NoRecords);
    }
    let infos: Vec<_> = root.children().filter(|n| n.has_tag_name_local("info")).collect();
    let good = infos
        .iter()
        .filter_map(|info| {
            let record = alert(|name| match name {
                "coordinates" => info
                    .children()
                    .find(|n| n.has_tag_name_local("point"))
                    .map(|point| child(point, name))
                    .unwrap_or_default(),
                _ => child(*info, name),
            })?;
            Some(finish(*info, record))
        })
        .collect();
    keep_if_sound(good, infos.len())
}

/// Tag comparison without the namespace.
trait LocalName {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl LocalName for roxmltree::Node<'_, '_> {
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::format;

    const NEWEST: &[u8] = include_bytes!("../tests/samples/lastQL.json");
    const ALERT: &[u8] = include_bytes!("../tests/samples/datagempa.json");
    const TEST_ALERT: &[u8] = include_bytes!("../tests/samples/datagempa-tes.json");
    const FELT: &[u8] = include_bytes!("../tests/samples/last30feltevent.xml");
    const STRONG: &[u8] = include_bytes!("../tests/samples/last30event.xml");
    const TSUNAMI: &[u8] = include_bytes!("../tests/samples/last30tsunamievent.xml");

    #[test]
    fn newest_quake_with_strings_for_numbers() {
        let quakes = quake_list(NEWEST).unwrap();
        assert_eq!(quakes.len(), 1);
        let q = &quakes[0];
        assert_eq!(
            (q.id.as_str(), q.mag, q.depth, q.phases, q.reviewed),
            ("bmg2026zbcx", Some(2.2), Some(10.0), Some(10), Some(true))
        );
        assert_eq!((q.lat, q.lon), (-8.302, 121.551));
        assert_eq!(format(q.time), "2026-12-23T08:59:33.723Z");
    }

    #[test]
    fn week_list_is_read_completely() {
        let week = quake_list(include_bytes!("../tests/samples/gempaQL.json")).unwrap();
        assert_eq!(week.len(), 1210);
    }

    #[test]
    fn one_broken_record_does_not_cost_the_file() {
        let good = String::from_utf8(NEWEST.to_vec()).unwrap();
        let feature = good
            .split_once("\"features\": [")
            .unwrap()
            .1
            .rsplit_once(']')
            .unwrap()
            .0;
        let mixed = format!("{{\"features\":[{feature},{{\"properties\":null}},{feature}]}}");
        assert_eq!(quake_list(mixed.as_bytes()).unwrap().len(), 2);
        let broken = format!("{{\"features\":[{feature},1,2,\"x\"]}}");
        assert_eq!(quake_list(broken.as_bytes()), Err(Bad::MostlyBroken));
    }

    #[test]
    fn rubbish_files_are_refused() {
        for body in ["", "<html>503</html>", "[]", "{}", "{\"features\":null}"] {
            assert_eq!(quake_list(body.as_bytes()), Err(Bad::Unreadable), "{body}");
        }
        assert_eq!(quake_list(b"{\"features\":[]}"), Err(Bad::NoRecords));
        assert_eq!(alert_list(b""), Err(Bad::Unreadable));
        assert_eq!(alert_list(b"<alert/>"), Err(Bad::NoRecords));
        assert_eq!(alert_list(FELT.get(..5000).unwrap()), Err(Bad::Unreadable));
        assert_eq!(newest_alert(b""), Err(Bad::Unreadable));
        assert_eq!(newest_alert(b"{\"status\":\"Actual\"}"), Err(Bad::NoRecords));
        // a test message says that it is one
        let alert = String::from_utf8(ALERT.to_vec()).unwrap();
        for changed in ["\"status\":\"\"", "\"state\":\"Actual\""] {
            let body = alert.replace("\"status\":\"Actual\"", changed);
            assert_eq!(newest_alert(body.as_bytes()), Err(Bad::NoRecords), "{changed}");
        }
    }

    #[test]
    fn hostile_ids_and_impossible_numbers_are_dropped() {
        let with = |id: &str, lat: &str, mag: &str| {
            format!(
                "{{\"features\":[{{\"properties\":{{\"id\":\"{id}\",\"time\":\"2026-12-23 08:59:33\",\"mag\":\"{mag}\"}},\"geometry\":{{\"coordinates\":[\"121\",\"{lat}\",1]}}}}]}}"
            )
        };
        assert_eq!(
            quake_list(with("bmg2026zbcx", "-8", "NaN").as_bytes()).unwrap()[0].mag,
            None
        );
        assert_eq!(
            quake_list(with("bmg2026zbcx", "-8", "99").as_bytes()).unwrap()[0].mag,
            None
        );
        assert!(quake_list(with("../../secret", "-8", "3").as_bytes()).is_err());
        assert!(quake_list(with("bmg2026zbcx", "-98", "3").as_bytes()).is_err());
    }

    #[test]
    fn long_place_names_are_cut() {
        let long = "9".repeat(100_000);
        let list = String::from_utf8(NEWEST.to_vec()).unwrap();
        let place = &quake_list(NEWEST).unwrap()[0].place;
        let list = list.replace(place.as_str(), &long);
        assert_eq!(quake_list(list.as_bytes()).unwrap()[0].place, "9".repeat(200));
        let body = String::from_utf8(ALERT.to_vec()).unwrap();
        let area = newest_alert(ALERT).unwrap().unwrap().0.alert.area;
        let body = body.replace(&format!("\"{area}\""), &format!("\"{long}\""));
        let cut = newest_alert(body.as_bytes()).unwrap().unwrap().0.alert.area;
        assert_eq!(cut, "9".repeat(200));
    }

    #[test]
    fn newest_alert_is_wib_and_signed() {
        let a = newest_alert(ALERT).unwrap().unwrap().0;
        assert_eq!(a.alert.wib_id, "20261223055210");
        assert_eq!(format(a.time), "2026-12-22T22:52:10.000Z");
        assert_eq!(
            (a.lat, a.lon, a.depth, a.mag),
            (-6.83, 107.09, Some(9.0), Some(3.0))
        );
        assert_eq!(
            a.alert.felt.as_deref(),
            Some("II - III Warungkondang, II Cilaku, II Cipanas, III Cianjur")
        );
        assert_eq!(
            a.alert.sent_at.map(format).as_deref(),
            Some("2026-12-22T22:57:10.000Z")
        );
    }

    #[test]
    fn falls_back_to_the_text_position() {
        let body = String::from_utf8(ALERT.to_vec())
            .unwrap()
            .replace("107.09,-6.83", "");
        let a = newest_alert(body.as_bytes()).unwrap().unwrap().0;
        assert_eq!((a.lat, a.lon), (-6.83, 107.09));
        assert_eq!(
            (
                signed("8.33 LU", "LS"),
                signed("8.33 LS", "LS"),
                signed("170.1 BB", "BB")
            ),
            (Some(8.33), Some(-8.33), Some(-170.1))
        );
    }

    #[test]
    fn a_tsunami_drill_is_never_an_alert() {
        assert_eq!(newest_alert(TEST_ALERT), Ok(None));
        let list = String::from_utf8(TSUNAMI.to_vec())
            .unwrap()
            .replace("<status>Actual</status>", "<status>TES</status>");
        assert_eq!(alert_list(list.as_bytes()), Err(Bad::NoRecords));
    }

    #[test]
    fn alert_lists_have_thirty_messages_each() {
        for (file, felt) in [(FELT, true), (STRONG, false), (TSUNAMI, false)] {
            let list = alert_list(file).unwrap();
            assert_eq!(list.len(), 30);
            assert!(
                list.iter()
                    .all(|a| a.alert.felt.is_some() == felt && a.alert.sent_at.is_some())
            );
        }
        let strong = alert_list(STRONG).unwrap();
        // the M>5 id is the send time, not the origin time
        assert_eq!(strong[0].alert.wib_id, "20261222163258");
        assert_eq!(format(strong[0].time), "2026-12-22T09:30:16.000Z");
        assert_eq!(alert_list(TSUNAMI).unwrap()[0].alert.instructions.len(), 4);
    }

    #[test]
    fn stations_as_in_the_file() {
        let list = stations(include_bytes!("../tests/samples/sensor_seismic.json")).unwrap();
        assert_eq!(list.len(), 411);
        assert!(
            list.iter()
                .all(|s| s.name == squeeze(&s.name) && !s.name.is_empty())
        );
        let one = |code: &str, name: &str, lat: &str| {
            format!(
                "{{\"features\":[{{\"properties\":{{\"id\":\"{code}\",\"stakeholder\":\"{name}\"}},\"geometry\":{{\"coordinates\":[\"112.23\",\"{lat}\",1]}}}}]}}"
            )
        };
        let read = |body: String| stations(body.as_bytes()).map(|mut list| list.remove(0).name);
        assert_eq!(read(one("RTJN", "", "-7.55")), Ok(String::new()));
        assert_eq!(read(one("RTJN", &"x".repeat(9000), "-7.55")), Ok("x".repeat(200)));
        for (code, lat) in [("", "-7.55"), ("<b>", "-7.55"), ("RTJN", "-755"), ("RTJN", "")] {
            assert_eq!(read(one(code, "Probolinggo", lat)), Err(Bad::MostlyBroken));
        }
    }

    #[test]
    fn a_list_that_lost_more_than_half_is_not_believed() {
        for (new, old) in [(5, 10), (0, 0), (9, 3)] {
            assert_eq!(long_enough(new, old), Ok(()), "{new} after {old}");
        }
        assert_eq!(long_enough(4, 10), Err(Bad::Shrunk));
    }

    #[test]
    fn catalogue_names_alert_ids() {
        let ids = catalogue_ids(include_bytes!("../tests/samples/katalog_gempa.json")).unwrap();
        assert_eq!(ids.len(), 12, "28 more quakes in the sample have short ids");
        assert!(ids.contains(&"20260815045823".to_string()));
        assert_eq!(catalogue_ids(b"<html>"), Err(Bad::Unreadable));
    }
}
