use super::*;
use crate::feeds::{alert_list, newest_alert, quake_list};
use crate::time::{SECOND, parse_utc};

const NOW: &str = "2026-12-23 09:15:00";

fn now() -> Ms {
    parse_utc(NOW).unwrap()
}

fn inner(id: &str, minutes_ago: i64, mag: f64) -> Inner {
    Inner {
        id: id.into(),
        time: now() - minutes_ago * MINUTE,
        lat: -8.0,
        lon: 120.0,
        depth: Some(10.0),
        mag: Some(mag),
        place: "Flores Sea".into(),
        reviewed: Some(false),
        phases: Some(12),
    }
}

fn alert(wib: &str, of: &Inner, subject: &str, felt: Option<&str>) -> AlertRecord {
    AlertRecord {
        time: of.time + SECOND,
        lat: of.lat + 0.1,
        lon: of.lon,
        depth: of.depth,
        mag: of.mag,
        alert: Alert {
            wib_id: wib.into(),
            subject: subject.into(),
            headline: String::new(),
            description: String::new(),
            instructions: vec![],
            area: "31 km BaratLaut MBAY".into(),
            potential: None,
            felt: felt.map(Into::into),
            sent_at: None,
        },
    }
}

/// 30 quakes of filler, so that single changes stay below the refetch limit.
fn week() -> Vec<Inner> {
    (0u8..30)
        .map(|i| Inner {
            lat: f64::from(i) - 20.0,
            ..inner(
                &format!(
                    "bmg2026aa{}a",
                    char::from(b'a' + i % 26).to_string() + if i < 26 { "" } else { "z" }
                ),
                60 * (i64::from(i) + 2),
                3.0,
            )
        })
        .collect()
}

fn started() -> Catalog {
    let mut c = Catalog::default();
    assert_eq!(
        c.add_quakes(QuakeSource::Week, week(), 1, now()),
        Outcome::Refetch
    );
    assert_eq!(c.seq(), 1);
    c
}

fn only(outcome: Outcome) -> Change {
    match outcome {
        Outcome::Changes(mut list) if list.len() == 1 => list.remove(0),
        other => panic!("expected one change, got {other:?}"),
    }
}

fn from_samples() -> Catalog {
    let mut c = Catalog::default();
    let quakes: [(QuakeSource, &[u8], i64); 3] = [
        (
            QuakeSource::Quarter,
            include_bytes!("../../tests/samples/3mgempaQL.json"),
            1,
        ),
        (
            QuakeSource::Week,
            include_bytes!("../../tests/samples/gempaQL.json"),
            2,
        ),
        (
            QuakeSource::Newest,
            include_bytes!("../../tests/samples/lastQL.json"),
            3,
        ),
    ];
    for (source, file, version) in quakes {
        c.add_quakes(source, quake_list(file).unwrap(), version, now());
    }
    let alerts: [(AlertSource, &[u8]); 3] = [
        (
            AlertSource::Tsunami,
            include_bytes!("../../tests/samples/last30tsunamievent.xml"),
        ),
        (
            AlertSource::Strong,
            include_bytes!("../../tests/samples/last30event.xml"),
        ),
        (
            AlertSource::Felt,
            include_bytes!("../../tests/samples/last30feltevent.xml"),
        ),
    ];
    for (source, file) in alerts {
        c.add_alerts(source, alert_list(file).unwrap(), 2, now());
    }
    let newest = newest_alert(include_bytes!("../../tests/samples/datagempa.json")).unwrap();
    c.add_alerts(
        AlertSource::Newest,
        newest.into_iter().map(|(record, _)| record).collect(),
        2,
        now(),
    );
    c
}

#[test]
fn new_then_revised_then_alerted() {
    let mut c = started();
    let first = inner("bmg2026zzza", 2, 6.4);
    let change = only(c.add_quakes(QuakeSource::Newest, vec![first.clone()], 10, now()));
    assert_eq!(
        (change.seq, change.kind, change.changed.len()),
        (2, ChangeKind::New, 0)
    );

    let revised = Inner {
        mag: Some(6.6),
        lat: -8.2,
        reviewed: Some(true),
        ..first.clone()
    };
    let later = now() + MINUTE;
    let change = only(c.add_quakes(QuakeSource::Newest, vec![revised.clone()], 11, later));
    assert_eq!((change.seq, change.kind), (3, ChangeKind::Update));
    assert_eq!(change.changed, ["lat", "mag", "reviewed"]);
    assert_eq!((change.quake.first_seen, change.quake.updated_at), (now(), later));

    let change = only(c.add_alerts(
        AlertSource::Newest,
        vec![alert("20261223161400", &first, "Gempa M>5", None)],
        12,
        later,
    ));
    assert_eq!(change.changed, ["wibIds"]);
    assert_eq!(change.quake.id, "bmg2026zzza");

    // the same data again is not news
    assert_eq!(
        c.add_quakes(QuakeSource::Newest, vec![revised], 13, later + MINUTE),
        Outcome::Nothing
    );
    assert_eq!(c.seq(), 4);
}

/// The alerts let BMKG's first values count from a little below their minimum.
#[test]
fn what_makes_a_quake_revised() {
    let first = inner("bmg2026zzza", 2, 3.4);
    let bare = Inner {
        mag: None,
        ..first.clone()
    };
    let revised = |c: &Catalog| c.find("bmg2026zzza").unwrap().0.revised;
    let later = |from: &Inner, change: fn(&mut Inner)| {
        let mut c = started();
        c.add_quakes(QuakeSource::Newest, vec![from.clone()], 10, now());
        assert!(!revised(&c));
        // a minute later the 7-day list has it too
        let mut to = from.clone();
        change(&mut to);
        let list = week().into_iter().chain([to]).collect();
        c.add_quakes(QuakeSource::Week, list, 11, now() + MINUTE);
        c
    };
    assert!(revised(&later(&first, |q| q.mag = Some(3.6))));
    assert!(revised(&later(&first, |q| q.depth = None)));
    assert!(revised(&later(&first, |q| q.lat += 0.1)));
    assert!(
        !revised(&later(&bare, |q| q.mag = Some(3.4))),
        "its first magnitude"
    );
    let named = later(&first, |q| {
        (q.phases, q.reviewed, q.place) = (Some(20), Some(true), "Flores Region".into());
    });
    assert!(!revised(&named), "nothing about the quake itself");

    // what else comes changes the entry, but not BMKG's values
    let mut c = later(&first, |_| ());
    let felt = alert("20261223161300", &first, "Gempa Dirasakan", Some("II Mbay"));
    let warning = alert("20261223161400", &first, "Warning Tsunami PD-1", None);
    c.add_alerts(AlertSource::Felt, vec![felt], 12, now() + 2 * MINUTE);
    c.add_alerts(AlertSource::Tsunami, vec![warning], 12, now() + 3 * MINUTE);
    let quake = c.find("bmg2026zzza").unwrap().0;
    assert!(quake.felt.is_some() && quake.tsunami.is_some() && quake.wib_ids.len() == 2);
    assert_eq!((quake.updated_at, quake.revised), (now() + 3 * MINUTE, false));

    // it stays revised: when something else comes, back at the first value, and after a restart
    let mut c = later(&first, |q| q.mag = Some(3.6));
    let felt = alert("20261223161300", &first, "Gempa Dirasakan", Some("II Mbay"));
    c.add_alerts(AlertSource::Felt, vec![felt], 12, now() + 2 * MINUTE);
    assert!(revised(&c));
    c.add_quakes(QuakeSource::Newest, vec![first], 12, now() + 3 * MINUTE);
    let stored = serde_json::to_string(&c).unwrap();
    assert!(revised(&c) && revised(&Catalog::from_json(&stored).unwrap()));
    // what was stored before this was noted
    let old = stored.replace(",\"revised\":true", "");
    assert!(old != stored && !revised(&Catalog::from_json(&old).unwrap()));
}

#[test]
fn an_older_file_never_overwrites_a_newer_one() {
    let mut c = started();
    let q = inner("bmg2026zzza", 2, 5.9);
    c.add_quakes(QuakeSource::Newest, vec![q.clone()], 20, now());
    let mut stale = week();
    stale.push(Inner { mag: Some(6.4), ..q });
    assert_eq!(
        c.add_quakes(QuakeSource::Week, stale, 19, now()),
        Outcome::Nothing
    );
    assert_eq!(c.find("bmg2026zzza").unwrap().0.mag, Some(5.9));
}

#[test]
fn an_alert_can_come_before_the_quake() {
    let mut c = started();
    let q = inner("bmg2026zzza", 3, 5.2);
    let change = only(c.add_alerts(
        AlertSource::Newest,
        vec![alert("20261223161200", &q, "Gempa M>5", None)],
        5,
        now(),
    ));
    assert_eq!(
        (change.kind, change.quake.id.as_str(), change.quake.place_lang),
        (ChangeKind::New, "20261223161200", PlaceLang::Id)
    );
    assert_eq!((change.quake.bmg_id, change.quake.reviewed), (None, None));

    let change = only(c.add_quakes(QuakeSource::Newest, vec![q], 6, now() + MINUTE));
    assert_eq!(
        (change.kind, change.quake.id.as_str()),
        (ChangeKind::Update, "bmg2026zzza")
    );
    assert!(change.changed.starts_with(&["id", "bmgId"]) && !change.changed.contains(&"wibIds"));
    assert_eq!(
        change.quake.first_seen,
        now(),
        "the quake was first seen as an alert"
    );
    // links with either id work
    assert_eq!(
        c.find("20261223161200").unwrap().0.id,
        c.find("bmg2026zzza").unwrap().0.id
    );
}

#[test]
fn one_quake_with_two_wib_ids() {
    let mut c = started();
    let q = inner("bmg2026zzza", 5, 5.2);
    c.add_quakes(QuakeSource::Newest, vec![q.clone()], 5, now());
    c.add_alerts(
        AlertSource::Strong,
        vec![alert("20261223161230", &q, "Gempa M>5", None)],
        6,
        now(),
    );
    let change = only(c.add_alerts(
        AlertSource::Felt,
        vec![alert(
            "20261223161000",
            &q,
            "Warning Gempa dirasakan",
            Some("III Mbay"),
        )],
        6,
        now(),
    ));
    assert_eq!(change.changed, ["wibIds", "felt"]);
    assert_eq!(change.quake.wib_ids, ["20261223161230", "20261223161000"]);
    assert_eq!(c.find("20261223161000").unwrap().1.len(), 2);
}

#[test]
fn alerts_join_the_closest_quake_and_only_within_limits() {
    let mut c = started();
    let main = inner("bmg2026zzza", 10, 5.5);
    let aftershock = inner("bmg2026zzzb", 8, 4.0);
    c.add_quakes(QuakeSource::Newest, vec![main.clone(), aftershock], 5, now());
    c.add_alerts(
        AlertSource::Newest,
        vec![alert("20261223160700", &main, "Gempa M>5", None)],
        5,
        now(),
    );
    assert_eq!(c.find("20261223160700").unwrap().0.id, "bmg2026zzza");
    // same minute, other end of the country
    let far = AlertRecord {
        lat: -8.0,
        lon: 100.0,
        ..alert("20261223160800", &main, "Gempa M>5", None)
    };
    c.add_alerts(AlertSource::Newest, vec![far], 6, now());
    assert_eq!(c.find("20261223160800").unwrap().0.bmg_id, None);
}

#[test]
fn tsunami_message_is_set_and_then_ended() {
    let mut c = started();
    let q = inner("bmg2026zzza", 30, 7.7);
    c.add_quakes(QuakeSource::Newest, vec![q.clone()], 5, now());
    let change = only(c.add_alerts(
        AlertSource::Newest,
        vec![alert("20261223154800", &q, "Warning Tsunami PD-1", None)],
        6,
        now(),
    ));
    assert_eq!(change.changed, ["wibIds", "tsunami"]);
    assert!(!change.quake.tsunami.unwrap().ended);
    let change = only(c.add_alerts(
        AlertSource::Newest,
        vec![alert("20261223161000", &q, "Warning Tsunami PD-4", None)],
        7,
        now(),
    ));
    assert!(change.quake.tsunami.unwrap().ended);
    // a later felt message does not hide the tsunami message
    c.add_alerts(
        AlertSource::Newest,
        vec![alert(
            "20261223161300",
            &q,
            "Warning Gempa dirasakan",
            Some("V Mbay"),
        )],
        8,
        now(),
    );
    assert_eq!(
        c.find("bmg2026zzza").unwrap().0.tsunami.unwrap().subject,
        "Warning Tsunami PD-4"
    );
}

#[test]
fn a_withdrawn_quake_goes_after_two_versions() {
    let mut c = started();
    let with: Vec<Inner> = week().into_iter().chain([inner("bmg2026zzza", 5, 4.0)]).collect();
    c.add_quakes(QuakeSource::Week, with, 2, now());
    let seq = c.seq();
    assert_eq!(
        c.add_quakes(QuakeSource::Week, week(), 3, now()),
        Outcome::Nothing
    );
    assert!(
        c.find("bmg2026zzza").is_some(),
        "one list without it is not enough"
    );
    assert_eq!(
        c.add_quakes(QuakeSource::Week, week(), 4, now()),
        Outcome::Refetch
    );
    assert!(c.find("bmg2026zzza").is_none());
    assert_eq!(c.seq(), seq + 1);
}

/// The 7-day list holds reviewed quakes only: on 2026-12-23 it still lacked a M4.5 from 4 minutes earlier.
#[test]
fn a_new_quake_the_list_does_not_have_yet_stays() {
    let mut c = started();
    c.add_quakes(QuakeSource::Newest, vec![inner("bmg2026zzza", 5, 4.0)], 2, now());
    for version in 3..8 {
        c.add_quakes(QuakeSource::Week, week(), version, now() + 5 * HOUR);
    }
    assert!(c.find("bmg2026zzza").is_some());
    for version in 8..10 {
        c.add_quakes(QuakeSource::Week, week(), version, now() + 7 * HOUR);
    }
    assert!(c.find("bmg2026zzza").is_none(), "never listed: BMKG dropped it");
}

#[test]
fn a_shrunken_list_deletes_nothing() {
    let mut c = started();
    for version in 2..8 {
        assert_eq!(
            c.add_quakes(
                QuakeSource::Week,
                week().into_iter().rev().take(5).collect(),
                version,
                now()
            ),
            Outcome::Nothing
        );
    }
    assert_eq!(c.list(0, 0.0).len(), 30);
}

#[test]
fn leaving_the_seven_day_window_is_not_a_withdrawal() {
    let mut c = started();
    let shorter: Vec<Inner> = week().into_iter().take(29).collect(); // the oldest has left the window
    for version in 2..6 {
        assert_eq!(
            c.add_quakes(QuakeSource::Week, shorter.clone(), version, now()),
            Outcome::Nothing
        );
    }
    assert_eq!(c.list(0, 0.0).len(), 30);
}

#[test]
fn quakes_from_the_future_are_ignored() {
    let mut c = started();
    assert_eq!(
        c.add_quakes(
            QuakeSource::Newest,
            vec![inner("bmg2026zzza", -60, 9.0)],
            5,
            now()
        ),
        Outcome::Nothing
    );
}

#[test]
fn state_survives_a_restart_without_news() {
    let mut c = from_samples();
    let json = serde_json::to_string(&c).unwrap();
    let mut restored = Catalog::from_json(&json).unwrap();
    assert_eq!(restored.list(0, 0.0), c.list(0, 0.0));
    let again = quake_list(include_bytes!("../../tests/samples/gempaQL.json")).unwrap();
    assert_eq!(
        restored.add_quakes(QuakeSource::Week, again.clone(), 9, now()),
        Outcome::Nothing
    );
    assert_eq!(c.add_quakes(QuakeSource::Week, again, 9, now()), Outcome::Nothing);
    assert_eq!(restored.seq(), c.seq());
    assert!(Catalog::from_json("{broken").is_none());
}

#[test]
fn old_quakes_are_archived_and_still_found() {
    let mut c = started();
    let q = inner("bmg2026zzza", 5, 3.0);
    c.add_quakes(
        QuakeSource::Newest,
        vec![q.clone(), inner("bmg2026zzzb", 5, 5.0)],
        2,
        now(),
    );
    assert!(c.prune(now()).is_empty());
    let archived = c.prune(now() + 9 * DAY);
    assert_eq!(archived.len(), 31, "all but the M5");
    assert!(c.find("bmg2026zzza").is_none() && c.find("bmg2026zzzb").is_some());
    let (ids, entry) = archived
        .iter()
        .find(|(ids, _)| ids.contains(&"bmg2026zzza".to_string()))
        .unwrap();
    assert_eq!(ids.len(), 1);
    let json = serde_json::to_string(entry).unwrap();
    let (quake, _) = serde_json::from_str::<Archived>(&json)
        .unwrap()
        .restore()
        .unwrap();
    assert_eq!(
        (quake.id.as_str(), quake.mag, quake.first_seen),
        ("bmg2026zzza", Some(3.0), now())
    );
    // nobody is told, and the next change still counts from here
    assert_eq!(
        only(c.add_quakes(QuakeSource::Newest, vec![inner("bmg2026zzzc", 0, 3.0)], 50, now())).kind,
        ChangeKind::New
    );
}

/// The fixtures were made from the same files by a separate implementation (Python, following the prototype).
#[test]
fn the_real_list_matches_the_contract_fixture() {
    let c = from_samples();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/quakes.json")).unwrap();
    let strip = |mut quake: serde_json::Value| {
        for ours in ["firstSeen", "updatedAt"] {
            assert!(quake.as_object_mut().unwrap().remove(ours).unwrap().is_string());
        }
        quake
    };
    let expected: Vec<_> = fixture["quakes"]
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(strip)
        .collect();
    let since = parse_utc(fixture["generatedAt"].as_str().unwrap()).unwrap() - 7 * DAY;
    let got: Vec<_> = c
        .list(since, 0.0)
        .into_iter()
        .map(|q| strip(serde_json::to_value(q).unwrap()))
        .collect();
    assert_eq!(got.len(), expected.len());
    for (got, expected) in got.iter().zip(&expected) {
        crate::testing::assert_same_json(got, expected);
    }
}

#[test]
fn list_filters_and_order() {
    let c = from_samples();
    let strong = c.list(now() - 7 * DAY, 5.0);
    assert!(strong.iter().all(|q| q.mag >= Some(5.0)) && !strong.is_empty());
    assert!(c.list(0, 0.0).is_sorted_by(|a, b| a.time >= b.time));
}

#[test]
fn the_record_of_every_size_goes_on_until_the_service_misses_a_week() {
    let mut c = Catalog::default();
    assert_eq!(c.all_since(), None);
    let list = |hours_ago: i64| vec![inner("bmg2026zzza", hours_ago * 60, 3.0)];
    c.add_quakes(QuakeSource::Quarter, list(24 * 30), 1, now());
    assert_eq!(c.all_since(), None, "the 90-day list has no small quakes");
    c.add_quakes(QuakeSource::Week, list(168), 1, now());
    let start = Some(now() - 7 * DAY);
    assert_eq!(c.all_since(), start);
    c.add_quakes(QuakeSource::Week, list(0), 2, now() + DAY);
    assert_eq!(c.all_since(), start, "later lists continue it");
    let saved = serde_json::to_string(&c).unwrap();
    let mut c = Catalog::from_json(&saved).unwrap();
    assert_eq!(c.all_since(), start, "also after a restart");
    c.add_quakes(QuakeSource::Week, list(-24 * 9), 3, now() + 16 * DAY);
    assert_eq!(
        c.all_since(),
        Some(now() + 9 * DAY),
        "off for too long: it starts again"
    );
}
