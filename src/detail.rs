//! One quake with everything BMKG published about it. Fetching is separate from assembling.

use futures_util::future::join_all;

use crate::catalog::gap;
use crate::files;
use crate::model::{Alert, DetailImage, Quake, QuakeDetail, Revision, Seismographs};
use crate::narrative;
use crate::time::{DAY, HOUR, MINUTE, Ms, SECOND};
use crate::upstream::{self, Got};

/// Alert ids asked for files, newest first. BMKG puts the reviewed files under the newest one, and a
/// request may only fetch 50 addresses: 10 files x 3 ids + 3 tsunami maps x 3 ids + 3 by bmgId = 42.
const IDS_TO_TRY: usize = 3;

const PICTURES: [(&str, &str); 7] = [
    ("shakemap", ".mmi.jpg"),
    ("shakemap-print", "_rev/intensity_logo.jpg"),
    ("impact", "_rev/impact_list.jpg"),
    ("station-map", "_rev/loc_map.png"),
    ("station-list", "_rev/stationlist_MMI.jpg"),
    ("report", "_rev/reports-1.jpg"),
    ("focal", "_focal.png"),
];
const TSUNAMI_MAPS: [(&str, &str); 3] = [
    ("tsunami-warning", ".wz.png"),
    ("tsunami-arrival", ".tt.png"),
    ("tsunami-height", ".ssh.png"),
];

/// Raw bodies as BMKG serves them. None means not published.
#[derive(Default)]
pub struct Files {
    pub history: Option<Vec<u8>>,
    pub tensor: Option<Vec<u8>>,
    pub stations: Option<Vec<u8>>,
    pub focal: Option<Vec<u8>>,
    pub narrative: Option<Vec<u8>>,
    pub images: Vec<DetailImage>,
    /// Some file could not be fetched, so None above may be our failure.
    pub incomplete: bool,
}

/// BMKG's second system writes the history and the moment tensor, and it numbers quakes for itself: 33 of 563 histories
/// were about another quake than the list has under that id. Solutions move, by up to 160 km, so one that fits is enough.
fn is_about(quake: &Quake, revisions: &[Revision]) -> bool {
    revisions.iter().any(|r| {
        let time = r.at - (r.minutes_after * MINUTE as f64) as Ms;
        let solution = r.lat.zip(r.lon).map(|(lat, lon)| (time, lat, lon));
        solution.is_some_and(|s| gap(quake, &s).is_some())
    })
}

/// `around` are the seismographs near the quake, None while it is not known which there are.
pub fn assemble(
    mut quake: Quake,
    alerts: Vec<Alert>,
    mut files: Files,
    around: Option<Seismographs>,
) -> QuakeDetail {
    let read = |body: &Option<Vec<u8>>| body.clone().unwrap_or_default();
    let mut revisions = files::revisions(&read(&files.history));
    if !is_about(&quake, &revisions) {
        // the history can also be missing. The tensor's text has a time and place of its own (130 of 130 had)
        let own = files::tensor_origin(&read(&files.tensor));
        if !own.map_or(revisions.is_empty(), |own| gap(&quake, &own).is_some()) {
            files.tensor = None;
            files.images.retain(|i| i.kind != "tensor");
        }
        revisions.clear();
    }
    let (focal, inner_id) = files::focal(&read(&files.focal));
    // older quakes have left the lists that join the two id systems, but this file names both
    quake.bmg_id = quake.bmg_id.or(inner_id);
    QuakeDetail {
        revisions,
        felt: files::felt_places(quake.felt.as_deref().unwrap_or_default()),
        shaking: files::station_shaking(&read(&files.stations), (quake.lat, quake.lon)),
        focal,
        tensor: files::moment_tensor(&read(&files.tensor)),
        images: files.images,
        narrative_html: narrative::sanitise(&String::from_utf8_lossy(&read(&files.narrative))),
        incomplete: files.incomplete || around.is_none(),
        seismographs: around,
        quake,
        alerts,
    }
}

/// How long an answer may be reused. BMKG adds most files within the hour, and moment tensors for days.
pub fn keep_for(age: Ms, incomplete: bool) -> Ms {
    match age {
        _ if incomplete => 5 * SECOND,
        a if a < HOUR => 15 * SECOND,
        a if a < DAY => MINUTE,
        a if a < 7 * DAY => 10 * MINUTE,
        _ => 6 * HOUR,
    }
}

pub async fn fetch(quake: &Quake) -> Files {
    let ids: Vec<&str> = quake
        .wib_ids
        .iter()
        .take(IDS_TO_TRY)
        .map(String::as_str)
        .collect();
    let mut failed = false;
    let mut keep = |got: Got| match got {
        Got::Found(body) => Some(body),
        Got::Absent => None,
        Got::Failed => {
            failed = true;
            None
        }
    };

    let maps = if quake.tsunami.is_some() {
        &TSUNAMI_MAPS[..]
    } else {
        &[]
    };
    let pictures = PICTURES.iter().chain(maps).map(|(kind, suffix)| {
        let ids = &ids;
        async move {
            let (mut url, mut got) = (String::new(), Got::Absent);
            for id in ids {
                let path = format!("{id}{suffix}");
                url = upstream::url(&path);
                got = upstream::exists(&path).await;
                if !matches!(got, Got::Absent) {
                    break;
                }
            }
            (*kind, url, got)
        }
    });
    let first = |suffix: &'static str| {
        let ids = &ids;
        async move {
            for id in ids {
                match upstream::get(&format!("{id}{suffix}")).await {
                    Got::Absent => {}
                    other => return other,
                }
            }
            Got::Absent
        }
    };
    let by_bmg_id = async {
        let focal = first("_focal.json").await;
        let named = match (&quake.bmg_id, &focal) {
            (Some(id), _) => Some(id.clone()),
            (None, Got::Found(body)) => files::focal(body).1,
            _ => None,
        };
        let Some(id) = named else {
            return (focal, Got::Absent, Got::Absent, None);
        };
        let picture = format!("mt.{id}.png");
        let (history, tensor, exists) = futures_util::join!(
            upstream::get_owned(format!("history.{id}.txt")),
            upstream::get_owned(format!("mt.{id}.txt")),
            upstream::exists(&picture),
        );
        (focal, history, tensor, Some((upstream::url(&picture), exists)))
    };
    let (pictures, (focal, history, tensor, tensor_picture), stations, narrative) = futures_util::join!(
        join_all(pictures),
        by_bmg_id,
        first("_rev/stationlist_MMI.txt"),
        first("_narasi.txt")
    );

    let images = pictures
        .into_iter()
        .chain(tensor_picture.map(|(url, got)| ("tensor", url, got)))
        .filter_map(|(kind, url, got)| keep(got).map(|_| DetailImage { kind, url }))
        .collect();
    Files {
        history: keep(history),
        tensor: keep(tensor),
        stations: keep(stations),
        focal: keep(focal),
        narrative: keep(narrative),
        images,
        incomplete: failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{AlertSource, Catalog, QuakeSource};
    use crate::feeds::{alert_list, quake_list};
    use crate::history::History;
    use crate::testing::assert_same_json;
    use crate::time::parse_utc;

    fn quake(id: &str) -> (Quake, Vec<Alert>) {
        let now = parse_utc("2026-12-23 09:15:00").unwrap();
        let mut c = Catalog::default();
        c.add_quakes(
            QuakeSource::Week,
            quake_list(include_bytes!("../tests/samples/gempaQL.json")).unwrap(),
            1,
            now,
        );
        c.add_quakes(
            QuakeSource::Quarter,
            quake_list(include_bytes!("../tests/samples/3mgempaQL.json")).unwrap(),
            1,
            now,
        );
        c.add_alerts(
            AlertSource::Strong,
            alert_list(include_bytes!("../tests/samples/last30event.xml")).unwrap(),
            1,
            now,
        );
        c.add_alerts(
            AlertSource::Felt,
            alert_list(include_bytes!("../tests/samples/last30feltevent.xml")).unwrap(),
            1,
            now,
        );
        c.find(id).unwrap()
    }

    fn check(id: &str, files: Files, fixture: &str) -> serde_json::Value {
        let (q, alerts) = quake(id);
        let mut got =
            serde_json::to_value(assemble(q, alerts, files, Some(Seismographs::default()))).unwrap();
        let mut expected: serde_json::Value = serde_json::from_str(fixture).unwrap();
        for ours in ["firstSeen", "updatedAt"] {
            got["quake"][ours].take();
            expected["quake"][ours].take();
        }
        // checked against the live bucket, not here
        got["images"].take();
        expected["images"].take();
        // checked in seismographs.rs
        got["seismographs"].take();
        expected["seismographs"].take();
        // entities are written differently: "&deg;" here, "°" in the fixture
        let html = |v: &mut serde_json::Value| {
            v["narrativeHtml"]
                .take()
                .as_str()
                .map(|s| s.replace("&deg;", "°").replace("&nbsp;", "\u{a0}"))
        };
        assert_eq!(html(&mut got), html(&mut expected));
        assert_same_json(&got, &expected);
        got
    }

    #[test]
    fn large_quake_matches_the_contract_fixture() {
        let files = Files {
            history: Some(include_bytes!("../tests/samples/history.bmg2026yrvr.txt").to_vec()),
            tensor: Some(include_bytes!("../tests/samples/mt.bmg2026yrvr.txt").to_vec()),
            focal: Some(include_bytes!("../tests/samples/20261218140942_focal.json").to_vec()),
            narrative: Some(include_bytes!("../tests/samples/20261218140942_narasi.txt").to_vec()),
            ..Files::default()
        };
        check(
            "bmg2026yrvr",
            files,
            include_str!("../tests/fixtures/quake-bmg2026yrvr.json"),
        );
    }

    #[test]
    fn quake_with_almost_nothing_matches_the_contract_fixture() {
        let got = check(
            "bmg2026zazw",
            Files::default(),
            include_str!("../tests/fixtures/quake-bmg2026zazw.json"),
        );
        assert!(got.get("incomplete").is_none(), "only present when true");
    }

    #[test]
    fn files_that_another_quake_has_under_the_same_id_count_as_not_published() {
        let got = |id: &str, history: &[u8], tensor: &[u8]| {
            let (q, alerts) = quake(id);
            let image = |kind| DetailImage {
                kind,
                url: String::new(),
            };
            let files = Files {
                history: Some(history.to_vec()),
                tensor: Some(tensor.to_vec()),
                images: vec![image("shakemap"), image("tensor")],
                ..Files::default()
            };
            let d = assemble(q, alerts, files, None);
            (d.revisions.len(), d.tensor.is_some(), d.images.len())
        };
        // an M2.9 in the Flores Sea; its file is about the M4.6 off Java, 8 seconds later and the next in the list
        let history = include_bytes!("../tests/samples/history.bmg2026ysvf.txt");
        assert_eq!(got("bmg2026ysvf", history, b""), (0, false, 1));
        assert_eq!(got("bmg2026ysvg", history, b""), (2, false, 2));
        // an M4.8 near the Mariana Islands; both files are about an M5.9 near Antarctica
        let history = include_bytes!("../tests/samples/history.bmg2026veiq.txt");
        let tensor = include_bytes!("../tests/samples/mt.bmg2026veiq.txt");
        assert_eq!(got("bmg2026veiq", history, tensor), (0, false, 1));
        // the right ones, although only the first solutions are near: the last one and the tensor are 160 km away
        let history = include_bytes!("../tests/samples/history.bmg2026uarb.txt");
        let tensor = include_bytes!("../tests/samples/mt.bmg2026uarb.txt");
        assert_eq!(got("bmg2026uarb", history, tensor), (2, true, 2));
    }

    #[test]
    fn a_moment_tensor_is_checked_without_a_history_too() {
        let got = |id: &str, history: &[u8], tensor: &[u8]| {
            let (q, alerts) = quake(id);
            let image = DetailImage {
                kind: "tensor",
                url: String::new(),
            };
            let files = Files {
                history: Some(history.to_vec()).filter(|h| !h.is_empty()),
                tensor: Some(tensor.to_vec()),
                images: vec![image],
                ..Files::default()
            };
            let d = assemble(q, alerts, files, None);
            (d.revisions.len(), d.tensor.is_some(), d.images.len())
        };
        let right = include_bytes!("../tests/samples/mt.bmg2026yrvr.txt");
        assert_eq!(got("bmg2026yrvr", b"", right), (0, true, 1));
        // about an M5.9 near Antarctica, not the M4.8 near the Mariana Islands
        let wrong = include_bytes!("../tests/samples/mt.bmg2026veiq.txt");
        assert_eq!(got("bmg2026veiq", b"", wrong), (0, false, 0));
        // it says itself that it is right, whatever the history is about
        let history = include_bytes!("../tests/samples/history.bmg2026veiq.txt");
        assert_eq!(got("bmg2026yrvr", history, right), (0, true, 1));
        // without a time and place of its own there is nothing to check it by, but a history
        let text = String::from_utf8_lossy(right).replace("OT:", "");
        assert_eq!(got("bmg2026yrvr", b"", text.as_bytes()), (0, true, 1));
        assert_eq!(got("bmg2026yrvr", history, text.as_bytes()), (0, false, 0));
    }

    #[test]
    fn a_station_is_as_far_away_as_in_the_station_history() {
        let list = include_bytes!("../tests/samples/20260815064918_stationlist_MMI.txt");
        let id = "20261208080640";
        let (mut q, alerts) = quake(id);
        let mut history = History::default();
        history.found(id.into(), 1, files::station_report(list).unwrap(), 0);
        // the list has 26.51 km for Riung, the way to the nearest part of the fault
        for (lat, lon, riung) in [(-8.41, 121.39, 40.1), (-8.33, 121.32, 34.2)] {
            (q.lat, q.lon) = (lat, lon);
            let known = [(id.to_string(), q.clone().into())].into();
            let past = serde_json::to_value(history.answer(&known, &[], 0)).unwrap();
            let past = |code: &str| &past["stations"][code]["readings"][0]["km"];
            assert_eq!(*past("RNFM"), riung);
            let files = Files {
                stations: Some(list.to_vec()),
                ..Files::default()
            };
            let here = serde_json::to_value(assemble(q.clone(), alerts.clone(), files, None)).unwrap();
            let stations = here["shaking"].as_array().unwrap();
            assert_eq!(stations.len(), 56);
            for s in stations {
                assert_eq!(s["km"], *past(s["code"].as_str().unwrap()), "{s}");
            }
        }
    }

    #[test]
    fn an_old_quake_learns_its_bmg_id_from_the_focal_file() {
        let (mut q, alerts) = quake("20261208080640");
        q.bmg_id = None;
        q.id = "20261208080640".into();
        let focal = include_bytes!("../tests/samples/20260815073130_focal.json").to_vec();
        let d = assemble(
            q,
            alerts,
            Files {
                focal: Some(focal),
                ..Files::default()
            },
            None,
        );
        assert_eq!(
            (d.quake.id.as_str(), d.quake.bmg_id.as_deref()),
            ("20261208080640", Some("bmg2026pwtr"))
        );
    }

    #[test]
    fn an_answer_without_the_seismographs_is_not_complete() {
        let got = |around| {
            let (q, alerts) = quake("bmg2026yrvr");
            serde_json::to_value(assemble(q, alerts, Files::default(), around)).unwrap()
        };
        let early = got(None);
        assert!(early["incomplete"] == true && early.get("seismographs").is_none());
        let known = got(Some(Seismographs::default()));
        assert!(known.get("incomplete").is_none() && known["seismographs"]["stations"].is_array());
    }

    #[test]
    fn young_quakes_are_refreshed_soon() {
        assert_eq!(keep_for(5 * MINUTE, false), 15 * SECOND);
        assert_eq!(keep_for(30 * DAY, false), 6 * HOUR);
        assert_eq!(keep_for(30 * DAY, true), 5 * SECOND);
    }
}
