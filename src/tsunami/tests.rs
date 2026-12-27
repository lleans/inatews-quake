use serde_json::{Value, json};

use super::*;
use crate::catalog::{AlertSource, Catalog, Outcome};
use crate::feeds::{Bad, newest_alert, tsunami_list};
use crate::testing::assert_same_json;
use crate::time::{HOUR, SECOND, parse_utc};

const LIST: &str = include_str!("../../tests/samples/last30tsunamievent.xml");
const DRILL: &str = include_str!("../../tests/samples/datagempa-tes.json");
const FIXTURE: &str = include_str!("../../tests/fixtures/tsunamis.json");

fn at(text: &str) -> Ms {
    parse_utc(text).unwrap()
}

fn now() -> Ms {
    at("2026-12-23 11:00:00")
}

fn read(xml: &str) -> Vec<Message> {
    let list = tsunami_list(xml.as_bytes()).unwrap();
    list.into_iter().map(|(r, w)| Message::new(&r, w)).collect()
}

/// The sample with only the messages whose id passes, as BMKG's list would have been then.
fn list_with(keep: impl Fn(&str) -> bool) -> String {
    let (head, rest) = LIST.split_once("<info>").unwrap();
    let infos: String = rest
        .trim_end()
        .trim_end_matches("</alert>")
        .split("<info>")
        .filter(|info| keep(tag(info, "eventid")))
        .map(|info| format!("<info>{info}"))
        .collect();
    format!("{head}{infos}</alert>")
}

fn tag<'a>(xml: &'a str, name: &str) -> &'a str {
    let rest = xml.split_once(&format!("<{name}>")).unwrap().1;
    rest.split_once("</").unwrap().0
}

fn one(id: &str) -> String {
    list_with(|i| i == id)
}

fn filled() -> Tsunamis {
    let mut t = Tsunamis::default();
    assert_eq!(t.add(read(LIST), 1).len(), 30);
    t
}

fn answer(t: &Tsunamis, now: Ms) -> Value {
    serde_json::from_str(&t.prepare(None, true, &[], |_| None, now).unwrap().body).unwrap()
}

fn states(t: &Tsunamis, now: Ms) -> Vec<String> {
    let events = answer(t, now)["events"].clone();
    let state = |e: &Value| e["state"].as_str().unwrap().to_string();
    events.as_array().unwrap().iter().map(state).collect()
}

fn count(message: &Value, list: &str) -> usize {
    message[list].as_array().unwrap().len()
}

#[test]
fn same_as_the_fixture_made_by_another_program() {
    let mut expected: Value = serde_json::from_str(FIXTURE).unwrap();
    // the ids of the quakes come from the quake list, which is not part of this test
    let ids: BTreeMap<String, String> = expected["events"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|e| e["messages"].as_array().unwrap().iter().map(move |m| (m, e)))
        .map(|(m, e)| {
            (
                m["wibId"].as_str().unwrap().into(),
                e["quakeId"].as_str().unwrap().into(),
            )
        })
        .collect();
    let gauges = gauges::tests::sample();
    let got = filled()
        .prepare(
            None,
            true,
            &gauges,
            |id| ids.get(id).cloned(),
            gauges::tests::now(),
        )
        .unwrap();
    let got: Value = serde_json::from_str(&got.body).unwrap();
    expected["generatedAt"] = got["generatedAt"].clone();
    assert_same_json(&got, &expected);
}

#[test]
fn five_events_with_their_messages_zones_and_gauges() {
    let answer = answer(&filled(), now());
    let rows: Vec<(&str, &str, usize, usize, usize)> = answer["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            assert_eq!(e["state"], "ended");
            let messages = e["messages"].as_array().unwrap();
            let most = |list| messages.iter().map(|m| count(m, list)).max().unwrap();
            (
                e["id"].as_str().unwrap(),
                e["time"].as_str().unwrap(),
                messages.len(),
                most("zones"),
                most("gauges"),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("20260815050037", "2026-08-14T21:58:24.000Z", 7, 22, 10),
            ("20260608064042", "2026-06-07T23:37:42.000Z", 6, 30, 9),
            ("20260402055618", "2026-04-01T22:48:16.000Z", 5, 10, 9),
            ("20251010085144", "2025-10-10T01:44:00.000Z", 6, 5, 8),
            ("20250730110705", "2025-07-29T23:24:51.000Z", 6, 10, 28),
        ]
    );
}

#[test]
fn the_first_warning_joins_although_time_and_magnitude_differ() {
    let answer = answer(&filled(), now());
    let august = &answer["events"][0];
    let first = &august["messages"][6];
    assert_eq!(
        (&first["stage"], &first["mag"], &first["lat"], &first["lon"]),
        (&json!("PD-1"), &json!(7.0), &json!(-8.33), &json!(121.32))
    );
    assert_eq!((&august["mag"], &august["lat"]), (&json!(7.7), &json!(-8.41)));
    assert_eq!(count(first, "zones"), 1, "BMKG listed one coast twice");
    // the highest gauge comes first, and stands in Flores although BMKG swapped latitude and longitude in PD-3.2
    let gauge = &august["messages"][3]["gauges"][0];
    assert_eq!(august["messages"][3]["stage"], "PD-3.2");
    assert_eq!(
        gauge,
        &json!({"name": "MAUROLE-ENDE", "lat": -8.5, "lon": 121.81, "height": 0.94, "at": "2026-08-14T22:27:00.000Z"})
    );
}

#[test]
fn only_a_misplaced_biak_gauge_is_moved() {
    let answer = answer(&filled(), now());
    let october = &answer["events"][3]["messages"][1];
    let place = |name: &str| {
        let gauges = october["gauges"].as_array().unwrap();
        let g = gauges.iter().find(|g| g["name"] == name).unwrap();
        (g["lat"].as_f64().unwrap(), g["lon"].as_f64().unwrap())
    };
    assert_eq!(october["wibId"], "20251010124436");
    assert_eq!(place("BIAK"), BIAK_HARBOUR);
    assert_eq!(
        place("HALMAHERABARAT"),
        (1.67, 127.58),
        "the gauge that does stand there"
    );

    assert_eq!(in_place("Biak,INDONESIA", (1.67, 127.58)), BIAK_HARBOUR);
    assert_eq!(
        in_place("BIAK", (-1.2, 136.1)),
        (-1.2, 136.1),
        "a right position stays"
    );
    assert_eq!(
        in_place("BIAKBARAT", (1.67, 127.58)),
        (1.67, 127.58),
        "another name"
    );
}

#[test]
fn far_away_gauges_and_the_closing_message() {
    let answer = answer(&filled(), now());
    let kamchatka = &answer["events"][4];
    let highest = &kamchatka["messages"][1]["gauges"][0];
    assert_eq!(
        (&highest["name"], &highest["lon"], &highest["height"]),
        (&json!("HALEIWA,HAWAII"), &json!(-158.1), &json!(1.3))
    );
    for event in answer["events"].as_array().unwrap() {
        let closing = &event["messages"][0];
        assert_eq!(
            (
                &closing["stage"],
                count(closing, "zones"),
                count(closing, "gauges")
            ),
            (&json!("PD-4"), 0, 0)
        );
        let newest = &event["messages"][1];
        assert!(count(newest, "zones") > 0 && count(newest, "gauges") > 0);
    }
}

#[test]
fn a_warning_is_active_until_bmkg_closes_it() {
    let (first, second, last) = ("20260815050037", "20260815050954", "20260815073130");
    let sent = at("2026-08-14 22:00:37");
    let mut t = Tsunamis::default();
    t.add(read(&list_with(|id| id < "20260815")), 1);
    assert_eq!(t.add(read(&one(first)), 2), [first]);
    assert_eq!(states(&t, sent + MINUTE)[0], "active");

    // silence never ends it; after a day we only no longer know
    assert_eq!(states(&t, sent + DAY - SECOND)[0], "active");
    assert_eq!(states(&t, sent + DAY)[0], "unknown");

    // the next message starts the day again
    t.add(read(&list_with(|id| id <= second)), 3);
    assert_eq!(states(&t, sent + DAY)[0], "active");
    let event = answer(&t, sent + HOUR)["events"][0].clone();
    assert_eq!((&event["id"], count(&event, "messages")), (&json!(first), 2));

    t.add(read(&list_with(|id| id <= last)), 4);
    assert_eq!(states(&t, sent + 3 * HOUR), ["ended"; 5]);

    // a new warning for the same quake after the closing message counts again
    let again = one(second)
        .replace(second, "20260815080000")
        .replace("15/08/2026 05:09:54", "15/08/2026 08:00:00");
    t.add(read(&again), 5);
    assert_eq!(states(&t, sent + 4 * HOUR)[0], "active");
}

#[test]
fn the_prepared_answer_is_made_again_only_when_needed() {
    let mut t = Tsunamis::default();
    assert!(
        t.prepare(None, true, &[], |_| None, now()).is_none(),
        "no data is not \"no tsunami\""
    );
    let first = "20260815050037";
    let sent = at("2026-08-14 22:00:37");
    t.add(read(&one(first)), 1);
    let link = |_: &str| Some(first.to_string());
    let made = t.prepare(None, true, &[], link, sent).unwrap();
    assert_eq!(made.until, sent + DAY);
    let again = |changed, id: &str, now| {
        t.prepare(Some(&made), changed, &[], |_| Some(id.into()), now)
            .is_some()
    };
    assert!(!again(false, first, sent + HOUR));
    assert!(again(true, first, sent + HOUR), "a message changed");
    assert!(
        again(false, "bmg2026pzzz", sent + HOUR),
        "the quake got its lasting id"
    );
    assert!(again(false, first, sent + DAY), "the 24 hours are over");
}

#[test]
fn an_answer_stored_before_there_were_open_gauges_is_made_again() {
    let made = filled().prepare(None, true, &[], |_| None, now()).unwrap();
    let mut stored = serde_json::to_value(&made).unwrap();
    assert!(serde_json::from_value::<Prepared>(stored.clone()).is_ok());
    let quakes = stored.as_object_mut().unwrap().remove("quakes").unwrap();
    stored["links"] = quakes;
    assert!(serde_json::from_value::<Prepared>(stored).is_err());
}

#[test]
fn events_stay_after_they_leave_the_list_and_after_a_restart() {
    let mut t = filled();
    let before = answer(&t, now());
    assert!(t.add(read(&list_with(|id| id > "2026")), 2).is_empty());
    assert_eq!(answer(&t, now()), before);
    let restored: Tsunamis = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
    assert_eq!(answer(&restored, now()), before);
}

#[test]
fn the_messages_beside_one_come_nearest_first() {
    let t = filled();
    let near = |id: &str| -> Vec<String> { t.beside(id).into_iter().map(|m| m.wib_id).collect() };
    let last = near("20251010132510");
    assert!(last.len() == 5 && last.is_sorted_by(|a, b| a > b), "{last:?}");
    assert_eq!(last.last().unwrap(), "20251010085144");
    let first = near("20251010085144");
    assert!(first.is_sorted() && first.len() == 5, "{first:?}");
    let [later, earlier] = [&last[1], &last[3]];
    assert_eq!(
        near(&last[2])[..2],
        [earlier.clone(), later.clone()],
        "the earlier of two"
    );
    assert!(near("20200101000000").is_empty());
}

/// Name and height of each gauge that a message to the owner knows of.
fn measured(t: &Tsunamis, id: &str) -> Vec<(String, f64)> {
    let gauges = t.about(&[id.into()]).unwrap().message.gauges;
    gauges.into_iter().map(|g| (g.name, g.height)).collect()
}

#[test]
fn a_gauge_that_bmkg_does_not_repeat_still_counts() {
    // October 2025: Essang had the highest from the first measurement on, but the next two messages left it out
    let mut t = Tsunamis::default();
    let mut course = Vec::new();
    for id in [
        "20251010085144",
        "20251010093608",
        "20251010101057",
        "20251010111622",
        "20251010124436",
        "20251010132510",
    ] {
        t.add(read(&one(id)), 1);
        let all = measured(&t, id);
        let heights: Vec<f64> = all.iter().map(|(_, height)| *height).collect();
        course.push((all.first().map(|(name, _)| name.clone()), heights));
    }
    let essang = |heights: &[f64]| (Some("ESSANG".to_string()), heights.to_vec());
    assert_eq!(
        course,
        [
            (None, vec![]),
            essang(&[0.17]),
            essang(&[0.17, 0.11, 0.05, 0.05]),
            essang(&[0.17, 0.16, 0.11, 0.1, 0.05, 0.05, 0.05]),
            essang(&[0.17, 0.16, 0.13, 0.11, 0.1, 0.05, 0.05, 0.05]),
            essang(&[0.17, 0.16, 0.13, 0.11, 0.1, 0.05, 0.05, 0.05]),
        ]
    );
    // each message is still given out as BMKG sent it
    let october = answer(&t, now())["events"][0].clone();
    let listed = october["messages"].as_array().unwrap().iter();
    assert_eq!(
        listed.map(|m| count(m, "gauges")).collect::<Vec<_>>(),
        [0, 8, 3, 3, 1, 0]
    );
}

#[test]
fn of_one_gauge_the_newest_entry_counts() {
    // the two messages of October in which Essang is alone, and three others are listed
    let first = one("20251010093608");
    let second = one("20251010101057").replace("MELONGUANE", "ESSANG");
    let after = |second: &str| {
        let mut t = Tsunamis::default();
        t.add(read(&first), 1);
        t.add(read(second), 2);
        measured(&t, "20251010101057")
    };
    let row = |name: &str, height| (name.to_string(), height);
    // BMKG put it right, here to a lower value
    let three = [row("ESSANG", 0.11), row("BEO", 0.05), row("GANALO", 0.05)];
    assert_eq!(after(&second), three);
    // listed twice in one message: the higher
    let twice = after(&second.replace("GANALO", "ESSANG"));
    assert_eq!(twice, three[..2]);
    // two are equally high: the one of the newer message is named
    let equal = one("20251010101057").replacen("<height>0.11<", "<height>0.17<", 1);
    let names: Vec<String> = after(&equal).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["MELONGUANE", "ESSANG", "BEO", "GANALO"]);
}

#[test]
fn an_event_keeps_its_id_when_an_older_message_turns_up() {
    let mut t = Tsunamis::default();
    t.add(read(&one("20260815050954")), 1);
    t.add(read(&one("20260815050037")), 2);
    let events = answer(&t, now())["events"].clone();
    assert_eq!(
        (events.as_array().unwrap().len(), &events[0]["id"]),
        (1, &json!("20260815050954"))
    );
    assert_eq!(events[0]["messages"][1]["wibId"], "20260815050037");
}

/// The first warning of August as another quake: later by `clock` and further east by `lon`.
fn another(clock: &str, lon: &str) -> String {
    one("20260815050037")
        .replace("20260815050037", "20260815050137")
        .replace("<time>04:58:23 WIB", &format!("<time>{clock} WIB"))
        .replace("121.32,-8.33", lon)
}

#[test]
fn two_quakes_close_in_time_or_place_stay_apart() {
    let events = |other: &str| {
        let mut t = Tsunamis::default();
        t.add(read(&one("20260815050037")), 1);
        t.add(read(other), 2);
        t.events.len()
    };
    assert_eq!(
        events(&another("04:58:40", "122.4,-8.33")),
        1,
        "16 s and 119 km: a hasty location"
    );
    assert_eq!(
        events(&another("04:58:40", "124.32,-8.33")),
        2,
        "same minute, 330 km away"
    );
    assert_eq!(
        events(&another("05:00:30", "121.32,-8.33")),
        2,
        "same place, 2 minutes later"
    );

    // and the closing message ends the right one
    let mut t = Tsunamis::default();
    t.add(read(&one("20260815050037")), 1);
    t.add(read(&another("05:00:30", "121.5,-8.33")), 2);
    t.add(read(&one("20260815073130")), 3);
    assert_eq!(states(&t, at("2026-08-15 01:00:00")), ["active", "ended"]);
}

#[test]
fn drills_never_appear() {
    assert_eq!(newest_alert(DRILL.as_bytes()), Ok(None));
    for status in ["TES", "Exercise", "Test", ""] {
        let list = LIST.replace("<status>Actual<", &format!("<status>{status}<"));
        assert_eq!(tsunami_list(list.as_bytes()), Err(Bad::NoRecords), "{status}");
    }
    // the drill's id is refused even if its status were wrong
    assert!(newest_alert(DRILL.replace("\"TES\"", "\"Actual\"").as_bytes()).is_err());
}

/// BMKG's drill, dressed up as a real message: the only sample of the tsunami form of `datagempa.json`.
fn from_drill(wib_id: &str) -> (AlertRecord, Warning) {
    let body = DRILL
        .replace("\"TES\"", "\"Actual\"")
        .replace("pacwave_20241030090400", wib_id);
    newest_alert(body.as_bytes()).unwrap().unwrap()
}

#[test]
fn the_newest_alert_brings_zones_and_gauges_too() {
    let (record, warning) = from_drill("20241030093000");
    let mut t = Tsunamis::default();
    t.add(vec![Message::new(&record, warning)], 1);
    let answer = answer(&t, at("2024-10-30 03:00:00"));
    let event = &answer["events"][0];
    let message = &event["messages"][0];
    assert_eq!(
        (&event["state"], &message["stage"]),
        (&json!("active"), &json!("PD-3.1"))
    );
    assert_eq!((count(message, "zones"), count(message, "gauges")), (57, 5));
    assert_eq!(
        message["zones"][0],
        json!({"province": "SULUT", "district": "KEPULAUAN SANGIHE", "level": "awas", "arrivalAt": "2024-10-30T02:01:15.000Z"})
    );
    assert_eq!(message["gauges"][0]["height"], 4.1);
    assert_eq!(message["gauges"][3]["at"], "2024-10-30T02:02:00.000Z");
}

#[test]
fn a_copy_without_lists_does_not_empty_them() {
    let mut t = Tsunamis::default();
    let (record, warning) = from_drill("20241030093000");
    t.add(vec![Message::new(&record, warning)], 1);
    assert!(
        t.add(
            vec![Message::new(
                &record,
                Warning::read(|_| String::new(), no_rows(), no_rows())
            )],
            2
        )
        .len()
        .eq(&1),
        "the maps are gone"
    );
    assert_eq!(count(&answer(&t, now())["events"][0]["messages"][0], "zones"), 57);
    // an older upload changes nothing
    let mut older = record.clone();
    older.mag = Some(1.0);
    assert!(
        t.add(vec![Message::new(&older, Warning::default())], 1)
            .is_empty()
    );
}

fn no_rows() -> impl Iterator<Item = fn(&str) -> String> {
    std::iter::empty()
}

#[test]
fn a_live_warning_reaches_the_quake_and_ends_with_it() {
    let mut catalog = Catalog::default();
    let mut t = Tsunamis::default();
    let mut feed = |xml: &str, version, now| {
        let list = tsunami_list(xml.as_bytes()).unwrap();
        let messages = list.iter().map(|(r, _)| r.clone()).collect();
        let outcome = catalog.add_alerts(AlertSource::Tsunami, messages, version, now);
        let changed = t.add(
            list.into_iter().map(|(r, w)| Message::new(&r, w)).collect(),
            version,
        );
        let made = t
            .prepare(None, true, &[], |id| catalog.id_of(id).cloned(), now)
            .unwrap();
        let answer: Value = serde_json::from_str(&made.body).unwrap();
        (outcome, changed, answer["events"][0].clone())
    };
    let start = at("2026-08-14 22:00:40");
    feed(&list_with(|id| id < "20260815"), 1, start - HOUR);
    let (outcome, changed, event) = feed(&list_with(|id| id <= "20260815050037"), 2, start);
    let Outcome::Changes(list) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(list.len() == 1 && !list[0].quake.tsunami.as_ref().unwrap().ended);
    assert_eq!(changed, ["20260815050037"]);
    assert_eq!(
        (&event["state"], &event["quakeId"]),
        (&json!("active"), &json!(list[0].quake.id))
    );

    let (outcome, _, event) = feed(LIST, 3, start + 3 * HOUR);
    let Outcome::Changes(list) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(list[0].changed.contains(&"tsunami") && list[0].quake.tsunami.as_ref().unwrap().ended);
    assert_eq!(
        (&event["state"], &event["id"]),
        (&json!("ended"), &json!("20260815050037"))
    );
    assert_eq!(
        event["quakeId"],
        json!(list[0].quake.id),
        "the quake has a new id now"
    );

    // news that only the tsunami list shows still reaches the pages
    let before = catalog.seq();
    let told = catalog.announce_tsunami("20260815050037", now()).unwrap();
    assert_eq!((told.seq, told.changed), (before + 1, vec!["tsunami"]));
    assert_eq!(told.quake.updated_at, now());
}

#[test]
fn damaged_parts_cost_only_themselves() {
    let id = "20260815070532";
    let whole = one(id);
    let message = |xml: &str| {
        Message::new(
            &tsunami_list(xml.as_bytes()).unwrap()[0].0,
            tsunami_list(xml.as_bytes()).unwrap().remove(0).1,
        )
        .message
    };
    let (first_zone, first_gauge) = ("<district>MANGGARAI BAGIAN UTARA<", "<height>0.94<");
    let with = |from: &str, to: &str| {
        assert!(whole.contains(from), "{from}");
        message(&whole.replacen(from, to, 1))
    };
    let sizes = |m: &TsunamiMessage| (m.zones.len(), m.gauges.len());
    assert_eq!(sizes(&message(&whole)), (22, 10));
    assert_eq!(sizes(&with(first_zone, "<district><")), (21, 10));
    assert_eq!(sizes(&with("<level>SIAGA<", "<level>?<")), (21, 10));
    for bad in ["", "NaN", "-1", "0,94", "9999"] {
        let m = with(first_gauge, &format!("<height>{bad}<"));
        assert_eq!((sizes(&m), m.gauges[0].height), ((22, 9), 0.54), "{bad}");
    }
    assert_eq!(sizes(&with("<loclatitude>-8.50<", "<loclatitude><")), (22, 9));
    assert_eq!(
        sizes(&with("<loclongitude>121.81<", "<loclongitude>999<")),
        (22, 9)
    );
    assert_eq!(with("<time>05:27 WIB<", "<time>soon<").gauges[0].at, None);
    assert_eq!(with("<time>05:02:23 WIB<", "<time><").zones[0].arrival_at, None);

    let m = with("<wzmap>20260815070532.wz.png<", "<wzmap><");
    assert!(m.maps.warning.is_none() && m.maps.arrival.is_some());
    for bad in [
        "../lastQL.json",
        "x/../y.png",
        "https://example.com/a.png",
        "a b.png",
        "a.png?x=.png",
    ] {
        assert_eq!(with("20260815070532.wz.png", bad).maps.warning, None, "{bad}");
    }
    assert_eq!(with("<magnitude>7.7<", "<magnitude><").mag, None);
    assert_eq!(
        with("<subject>Warning Tsunami PD-3.4<", "<subject>Tsunami<").stage,
        "Tsunami"
    );
    assert_eq!(
        with("<timesent>15/08/2026 07:05:32WIB<", "<timesent><").sent_at,
        None
    );

    // without a sending time the id tells the age, and without "PD-4" the headline still closes
    let mut t = Tsunamis::default();
    t.add(
        read(&whole.replace("<timesent>15/08/2026 07:05:32WIB<", "<timesent><")),
        1,
    );
    assert_eq!(states(&t, at("2026-08-15 01:00:00")), ["active"]);
    t.add(
        read(&one("20260815073130").replace("Warning Tsunami PD-4", "")),
        2,
    );
    assert_eq!(states(&t, at("2026-08-15 01:00:00")), ["ended"]);
}

/// Fields of the zone row or gauge row number `i`.
fn row(i: usize) -> impl Fn(&str) -> String {
    move |name: &str| match name {
        "district" | "location" => format!("Place {i}"),
        "level" => "SIAGA".into(),
        "loclatitude" => "-2".into(),
        "loclongitude" => "100".into(),
        "height" => "1".into(),
        _ => String::new(),
    }
}

#[test]
fn a_zone_listed_twice_is_given_once_in_its_first_place() {
    let rows = [3, 1, 3, 2, 1].into_iter().map(row);
    let warning = Warning::read(|_| String::new(), rows, std::iter::empty());
    let districts: Vec<&str> = warning.zones.iter().map(|z| z.district.as_str()).collect();
    assert_eq!(districts, ["Place 3", "Place 1", "Place 2"]);
}

#[test]
fn only_so_many_rows_and_messages_are_read() {
    let rows = || (0..100_000).map(row);
    let warning = Warning::read(|_| String::new(), rows(), rows());
    assert_eq!((warning.zones.len(), warning.gauges.len()), (MAX_ROWS, MAX_ROWS));

    let first = read(LIST).remove(0);
    let many: Vec<Message> = (0..MAX_MESSAGES + 10)
        .map(|i| {
            let mut m = first.clone();
            m.message.wib_id = format!("2026040205{i:04}");
            m
        })
        .collect();
    let changed = Tsunamis::default().add(many, 1);
    assert_eq!(changed.len(), MAX_MESSAGES);
    assert_eq!(changed[0], "20260402050010", "the newest are kept");
}
