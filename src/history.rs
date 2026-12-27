//! How strongly each station has shaken in past quakes, from BMKG's reviewed station lists. BMKG drops a quake
//! from its feeds after weeks but leaves the list in place, so what was read once is kept for good.
//! Pure state, like the catalogue: lists go in, one answer for all stations comes out.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::catalog::{Placed, gap};
use crate::model::{HistoryQuake, HistoryReading, PlaceLang, Station, StationHistory, StationPast};
use crate::parse::{is_code, on_earth, round, short_place};
use crate::stations::{Entries, Entry};
use crate::time::{DAY, HOUR, MINUTE, Ms, parse_wib_id};
use crate::towns::km;

/// Lists asked for in one round, so that the backfill stays gentle.
pub const PER_ROUND: usize = 4;

/// One `_rev/stationlist_MMI.txt`: the quake as its heading gives it, and the stations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StationReport {
    pub time: Ms,
    pub lat: f64,
    pub lon: f64,
    pub mag: Option<f64>,
    pub depth: Option<f64>,
    pub place: String,
    pub stations: Vec<Shaken>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shaken {
    pub code: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub mmi: Option<u8>,
    pub pga: Option<f64>,
}

impl Placed for StationReport {
    fn at(&self) -> (Ms, f64, f64) {
        (self.time, self.lat, self.lon)
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    /// Upload time of the file.
    version: i64,
    report: StationReport,
}

#[derive(Default, Serialize, Deserialize)]
pub struct History {
    /// By alert id. One quake can have several.
    lists: BTreeMap<String, Stored>,
    /// Alert ids named by BMKG's catalogue of damaging quakes, which reaches further back than the alerts.
    catalogue: BTreeSet<String>,
    /// When BMKG last gave an answer for an id, be it a list or "not there".
    asked: BTreeMap<String, Ms>,
}

/// Lists appear 25 to 60 minutes after a quake, sometimes after days, and are corrected now and then.
/// None: one answer is enough.
fn ask_again_after(age: Ms) -> Option<Ms> {
    match age {
        a if a < 6 * HOUR => Some(5 * MINUTE),
        a if a < 2 * DAY => Some(HOUR),
        a if a < 30 * DAY => Some(DAY),
        _ => None,
    }
}

impl History {
    pub fn set_catalogue(&mut self, ids: Vec<String>) {
        self.catalogue = ids.into_iter().collect();
    }

    /// When each id is due, for the alerts known now and the catalogue. Ids that need no more asking are left out.
    fn due<'a>(&'a self, alerts: &'a [String], now: Ms) -> impl Iterator<Item = (Ms, &'a String)> {
        let ids: BTreeSet<&String> = alerts.iter().chain(&self.catalogue).collect();
        ids.into_iter().rev().filter_map(move |id| {
            let at = match self.asked.get(id) {
                None => 0,
                Some(asked) => asked + ask_again_after(now - parse_wib_id(id)?)?,
            };
            Some((at, id))
        })
    }

    /// The ids to ask for now, newest first.
    pub fn round(&self, alerts: &[String], now: Ms) -> Vec<String> {
        self.due(alerts, now)
            .filter(|(at, _)| *at <= now)
            .take(PER_ROUND)
            .map(|(_, id)| id.clone())
            .collect()
    }

    /// When the next round is due.
    pub fn next_round(&self, alerts: &[String], now: Ms) -> Ms {
        self.due(alerts, now).map(|(at, _)| at).min().unwrap_or(Ms::MAX)
    }

    pub fn absent(&mut self, id: String, now: Ms) {
        self.asked.insert(id, now);
    }

    /// True when the list is new or was corrected.
    pub fn found(&mut self, id: String, version: i64, report: StationReport, now: Ms) -> bool {
        self.asked.insert(id.clone(), now);
        if self.lists.get(&id).is_some_and(|old| old.version >= version) {
            return false;
        }
        self.lists.insert(id, Stored { version, report });
        true
    }

    /// BMKG's newest list under these alert ids, with its version. It must be `about` their quake by its own heading.
    pub fn list(&self, ids: &[String], about: &impl Placed) -> Option<(i64, &StationReport)> {
        ids.iter()
            .filter_map(|id| self.lists.get(id))
            .filter(|stored| gap(about, &stored.report).is_some())
            .max_by_key(|stored| stored.version)
            .map(|stored| (stored.version, &stored.report))
    }

    /// Lists of the same quake, newest upload first. The same rule decides here as for quakes and alerts.
    fn by_quake(&self) -> Vec<Vec<(&String, &StationReport)>> {
        let mut lists: Vec<_> = self.lists.iter().collect();
        lists.sort_by_key(|(_, stored)| std::cmp::Reverse(stored.version));
        let mut quakes: Vec<Vec<(&String, &StationReport)>> = Vec::new();
        for (id, Stored { report, .. }) in lists {
            let same = quakes
                .iter_mut()
                .find(|q| q.first().is_some_and(|(_, first)| gap(*first, report).is_some()));
            match same {
                Some(quake) => quake.push((id, report)),
                None => quakes.push(vec![(id, report)]),
            }
        }
        quakes
    }

    /// The alert ids that have a list.
    pub fn list_ids(&self) -> Vec<String> {
        self.lists.keys().cloned().collect()
    }

    /// What the newest list with each station says about it.
    pub fn entries(&self) -> Entries {
        let mut lists: Vec<&Stored> = self.lists.values().collect();
        lists.sort_by_key(|stored| stored.version);
        let entry = |s: &Shaken, version: i64| {
            let (lat, lon) = on_earth(s.lat, s.lon, 4)?;
            let entry = Entry {
                name: short_place(s.name.clone()),
                lat,
                lon,
                since: version / 1000,
            };
            is_code(&s.code).then(|| (s.code.clone(), entry))
        };
        lists
            .into_iter()
            .flat_map(|list| list.report.stations.iter().filter_map(|s| entry(s, list.version)))
            .collect()
    }

    /// `known` has the quakes that `/v1/quakes/{id}` can open, by alert id, as that address describes them, and
    /// `stations` what `/v1/stations` says about the places.
    pub fn answer(
        &self,
        known: &BTreeMap<String, HistoryQuake>,
        stations: &[Station],
        now: Ms,
    ) -> StationHistory {
        let listed: BTreeMap<&str, &Station> = stations.iter().map(|s| (s.code.as_str(), s)).collect();
        let mut rows: Vec<(HistoryQuake, &StationReport)> = self
            .by_quake()
            .iter()
            .filter_map(|lists| {
                let (id, report) = *lists.first()?;
                let known = lists.iter().find_map(|(id, _)| known.get(*id)).cloned();
                let quake = known.unwrap_or_else(|| HistoryQuake {
                    id: id.clone(),
                    time: report.time,
                    mag: report.mag,
                    depth: report.depth,
                    place: report.place.clone(),
                    place_lang: PlaceLang::Id,
                    open: false,
                    at: (report.lat, report.lon),
                });
                Some((quake, report))
            })
            .collect();
        rows.sort_by_key(|(quake, _)| std::cmp::Reverse(quake.time));
        let mut stations: BTreeMap<String, StationPast> = BTreeMap::new();
        for (index, (quake, report)) in rows.iter().enumerate() {
            for s in &report.stations {
                // the first list to name a station is the newest, so its name and place are kept
                let station = stations.entry(s.code.clone()).or_insert_with(|| {
                    let listed = listed.get(s.code.as_str());
                    StationPast {
                        name: s.name.clone(),
                        lat: s.lat,
                        lon: s.lon,
                        doubtful: listed.is_some_and(|l| l.doubtful),
                        readings: Vec::new(),
                    }
                });
                station.readings.push(HistoryReading {
                    quake: index,
                    mmi: s.mmi,
                    pga: s.pga,
                    km: round(km(quake.at, (s.lat, s.lon)), 1),
                });
            }
        }
        StationHistory {
            generated_at: now,
            quakes: rows.into_iter().map(|(quake, _)| quake).collect(),
            stations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::station_report;
    use crate::time::{format, parse_utc};

    /// Uploaded in this order. The first four are one quake: M7.7 near Mbay, 15 August 2026, 04:58:24 WIB.
    const LISTS: [(&str, i64, &[u8]); 6] = [
        (
            "20260815050954",
            1,
            include_bytes!("../tests/samples/20260815050954_stationlist_MMI.txt"),
        ),
        (
            "20260815045823",
            2,
            include_bytes!("../tests/samples/20260815045823_stationlist_MMI.txt"),
        ),
        (
            "20260815062839",
            3,
            include_bytes!("../tests/samples/20260815062839_stationlist_MMI.txt"),
        ),
        (
            "20260815064918",
            4,
            include_bytes!("../tests/samples/20260815064918_stationlist_MMI.txt"),
        ),
        (
            "20250919011950",
            5,
            include_bytes!("../tests/samples/20250919011950_stationlist_MMI.txt"),
        ),
        (
            "20261208080640",
            6,
            include_bytes!("../tests/samples/20261208080640_stationlist_MMI.txt"),
        ),
    ];

    fn now() -> Ms {
        parse_utc("2026-12-23 09:15:00").unwrap()
    }

    fn filled() -> History {
        let mut h = History::default();
        for (id, version, body) in LISTS {
            assert!(h.found(id.into(), version, station_report(body).unwrap(), now()));
        }
        h
    }

    fn unknown(h: &History) -> StationHistory {
        h.answer(&BTreeMap::new(), &[], now())
    }

    #[test]
    fn four_lists_of_one_quake_count_once() {
        let h = filled();
        let answer = unknown(&h);
        let times: Vec<String> = answer.quakes.iter().map(|q| format(q.time)).collect();
        assert_eq!(
            times,
            [
                "2026-12-08T01:03:46.000Z",
                "2026-08-14T21:58:24.000Z",
                "2025-09-18T18:19:50.000Z"
            ]
        );
        assert_eq!(answer.quakes[1].id, "20260815064918", "the newest list is used");
        let in_quake = |n| {
            answer
                .stations
                .values()
                .flat_map(|s| &s.readings)
                .filter(|r| r.quake == n)
                .count()
        };
        assert_eq!([in_quake(0), in_quake(1), in_quake(2)], [33, 56, 11]);
        for (code, s) in &answer.stations {
            assert!(
                s.readings.windows(2).all(|w| w[0].quake < w[1].quake),
                "{code}: newest first, each quake once"
            );
        }
    }

    #[test]
    fn the_newest_list_with_a_station_says_where_it_is() {
        let list = |code: &str, name: &str, lat: f64| {
            let mut report = station_report(LISTS[5].2).unwrap();
            report.stations.truncate(1);
            let station = &mut report.stations[0];
            (station.code, station.name, station.lat, station.lon) = (code.into(), name.into(), lat, 113.25);
            report
        };
        let mut h = History::default();
        let mut add = |id: &str, day: i64, report| {
            // BMKG counts microseconds
            assert!(h.found(id.into(), day * DAY * 1000, report, now()));
        };
        // an older quake can get a newer list
        add("20250919011950", 20, list("AAI", "Newer", -1.00004));
        add("20261208080640", 10, list("AAI", "Older", -2.0));
        add("20250919011951", 11, list("ABC", "Alone", -3.0));
        add("20250919011952", 12, list("<b>", "No code", -3.0));
        add("20250919011953", 13, list("DEF", "Not on earth", -93.0));
        let entry = |name: &str, lat, day| Entry {
            name: name.into(),
            lat,
            lon: 113.25,
            since: day * DAY,
        };
        let expected = [
            ("AAI", entry("Newer", -1.0, 20)),
            ("ABC", entry("Alone", -3.0, 11)),
        ];
        assert_eq!(
            h.entries(),
            expected.map(|(code, e)| (code.to_string(), e)).into()
        );
    }

    /// The first station of the history, and what the history says when the list of stations has it at `moved`.
    fn with(change: impl Fn(&mut Station)) -> (String, StationHistory) {
        let h = filled();
        let (code, past) = unknown(&h).stations.into_iter().next().unwrap();
        assert!(!past.doubtful);
        let mut listed = Station {
            code: code.clone(),
            lat: past.lat,
            lon: past.lon,
            ..Station::default()
        };
        change(&mut listed);
        (code, h.answer(&BTreeMap::new(), &[listed], now()))
    }

    #[test]
    fn a_doubtful_place_is_marked() {
        let (one, answer) = with(|s| s.doubtful = true);
        let marked: Vec<&String> = answer
            .stations
            .iter()
            .filter(|(_, s)| s.doubtful)
            .map(|(code, _)| code)
            .collect();
        assert_eq!(marked, [&one]);
        let json = serde_json::to_value(&answer).unwrap();
        assert_eq!(json["stations"][&one]["doubtful"], true);
        assert_eq!(
            json.to_string().matches("doubtful").count(),
            1,
            "only where it is true"
        );
    }

    #[test]
    fn a_quake_has_the_newest_list_that_is_about_it() {
        let h = filled();
        let list = |ids: &[&str], time: &str, lat: f64| {
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            let (version, report) = h.list(&ids, &(parse_utc(time).unwrap(), lat, 121.4))?;
            Some((version, report.stations.len()))
        };
        let mbay = ["20260815045823", "20260815064918", "20260815050954"];
        assert_eq!(list(&mbay, "2026-08-14 21:58:24", -8.4), Some((4, 56)));
        assert_eq!(
            list(&mbay[..1], "2026-08-14 21:58:24", -8.4).map(|l| l.0),
            Some(2)
        );
        assert!(list(&["20260815045824"], "2026-08-14 21:58:24", -8.4).is_none());
        // the id is right, but the list is about something else
        assert!(list(&mbay, "2026-08-14 22:58:24", -8.4).is_none());
        assert!(list(&mbay, "2026-08-14 21:58:24", -2.4).is_none());
    }

    #[test]
    fn order_of_arrival_does_not_matter() {
        let mut h = History::default();
        for (id, version, body) in LISTS.into_iter().rev() {
            h.found(id.into(), version, station_report(body).unwrap(), now());
        }
        let json = |h: &History| serde_json::to_string(&unknown(h)).unwrap();
        assert_eq!(json(&h), json(&filled()));
        let stored: History = serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!(json(&stored), json(&h), "survives a restart");
    }

    #[test]
    fn a_known_quake_is_described_like_everywhere_else() {
        let h = filled();
        let quake = |id: &str| HistoryQuake {
            id: id.into(),
            time: now(),
            mag: Some(5.0),
            depth: None,
            place: "Sumbawa Region, Indonesia".into(),
            place_lang: PlaceLang::En,
            open: true,
            at: (0.0, 0.0),
        };
        // an older list's id is enough to know the quake
        let known = [
            ("20261208080640".to_string(), quake("bmg2026xzcq")),
            ("20260815045823".to_string(), quake("20260815073130")),
        ]
        .into();
        let answer = h.answer(&known, &[], now());
        let got: Vec<(&str, bool)> = answer.quakes.iter().map(|q| (q.id.as_str(), q.open)).collect();
        assert_eq!(got.len(), 3);
        for expected in [
            ("bmg2026xzcq", true),
            ("20260815073130", true),
            ("20250919011950", false),
        ] {
            assert!(got.contains(&expected), "{got:?}");
        }
    }

    #[test]
    fn distances_are_from_the_heading_when_the_quake_is_not_known() {
        // stored when BMKG's own distances were still kept
        let stored = r#"{"lists":{"20260815064918":{"version":4,"report":{"time":1786744704000,"lat":-8.41,
            "lon":121.39,"mag":7.7,"depth":15.0,"place":"30 km TimurLaut MBAY-NAGEKEO-NTT","stations":[{"code":"RNFM",
            "name":"Riung, Ngada","lat":-8.429,"lon":121.026,"km":26.51,"mmi":6,"pga":340.8822}]}}},
            "catalogue":["20260815064918"],"asked":{"20260815064918":1798000000000}}"#;
        let old: History = serde_json::from_str(stored).unwrap();
        for h in [old, filled()] {
            let answer = serde_json::to_value(unknown(&h)).unwrap();
            assert_eq!(answer["stations"]["RNFM"]["readings"][0]["km"], 40.1);
        }
    }

    #[test]
    fn only_a_newer_upload_replaces_a_list() {
        let mut h = filled();
        let (id, version, body) = LISTS[3];
        let mut report = station_report(body).unwrap();
        assert!(!h.found(id.into(), version, report.clone(), now()));
        report.stations.truncate(1);
        assert!(!h.found(id.into(), version - 1, report.clone(), now()));
        assert!(h.found(id.into(), version + 9, report, now()));
    }

    #[test]
    fn the_backfill_goes_in_small_rounds_and_ends() {
        let mut h = History::default();
        h.set_catalogue(vec![
            "20240109034845".into(),
            "20210114160541".into(),
            "20260815045823".into(),
        ]);
        let alerts: Vec<String> = ["20261223155000", "20261222163258", "20261210010121"]
            .map(String::from)
            .into();
        let first = h.round(&alerts, now());
        assert_eq!(
            first,
            [
                "20261223155000",
                "20261222163258",
                "20261210010121",
                "20260815045823"
            ]
        );
        for id in first {
            h.absent(id, now());
        }
        assert_eq!(h.next_round(&alerts, now()), 0, "more to do");
        let second = h.round(&alerts, now());
        assert_eq!(second, ["20240109034845", "20210114160541"]);
        for id in second {
            h.absent(id, now());
        }
        assert!(h.round(&alerts, now()).is_empty());
        assert_eq!(h.next_round(&alerts, now()), now() + 5 * MINUTE);

        // recent quakes are looked at again, less and less often; old ones never
        let at = |ms: Ms| h.round(&alerts, now() + ms);
        assert_eq!(at(5 * MINUTE), ["20261223155000"]);
        assert_eq!(at(HOUR), ["20261223155000", "20261222163258"]);
        assert_eq!(at(DAY), ["20261223155000", "20261222163258", "20261210010121"]);
        assert!(at(60 * DAY).is_empty());
    }

    #[test]
    fn nothing_to_ask_for() {
        let h = History::default();
        assert!(h.round(&[], now()).is_empty());
        assert_eq!(h.next_round(&[], now()), Ms::MAX);
        assert!(unknown(&h).quakes.is_empty());
    }
}
