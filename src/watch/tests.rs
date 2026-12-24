use super::*;
use crate::model::{PlaceLang, Tsunami};

const NOW: Ms = 1_798_000_000_000;

fn quake(id: &str, mag: Option<f64>) -> Quake {
    Quake {
        id: id.into(),
        bmg_id: Some(id.into()),
        wib_ids: Vec::new(),
        time: NOW - 3 * MINUTE,
        lat: -6.261,
        lon: 104.235,
        depth: Some(48.0),
        mag,
        place: "Sunda Strait, Indonesia".into(),
        place_lang: PlaceLang::En,
        reviewed: None,
        phases: None,
        felt: Some("III Bengkunat, II - III Liwa, II-III Ile Ape".into()),
        tsunami: None,
        first_seen: NOW,
        updated_at: NOW,
    }
}

fn sample() -> Value {
    data(
        Event::Quake,
        &quake("bmg2026yzik", Some(5.1)),
        "Home",
        "https://site.example",
        "https://p.example/a.png",
    )
}

fn wanted(change: impl FnOnce(&mut Value)) -> Wanted {
    let mut value = json!({
        "name": "Home", "minMag": 4, "on": true, "area": { "kind": "box", "west": 100, "south": -10, "east": 110, "north": 0 },
        "hooks": [{ "id": "hook0001", "address": "https://hooks.example/abcd1234", "template": PRESETS[0].1 }],
    });
    change(&mut value);
    serde_json::from_value(value).unwrap()
}

fn dog() -> Watchdog {
    let mut dog = Watchdog::default();
    dog.put("watch001", wanted(|_| ()), &[sample()], NOW - HOUR)
        .unwrap();
    dog
}

fn events(dog: &Watchdog) -> Vec<Event> {
    dog.due(NOW).iter().map(|t| t.event).collect()
}

#[test]
fn every_preset_is_valid_with_and_without_details() {
    let mut bare = quake("bmg2026yzik", None);
    (bare.depth, bare.felt) = (None, None);
    let bare = data(Event::Quake, &bare, "a \"b\" \\", "https://site.example", "");
    for (name, preset) in PRESETS {
        for data in [&sample(), &bare] {
            assert_eq!(template::message(preset, data).err(), None, "{name}");
        }
    }
    let discord: Value = serde_json::from_str(&template::message(PRESETS[1].1, &sample()).unwrap()).unwrap();
    assert_eq!(discord["content"], "**M5.1** Sunda Strait");
    // a tried tsunami message is marked in its headline only, so each one has to show that
    let mut warned = quake("bmg2026yzik", None);
    warned.tsunami = Some(Tsunami {
        subject: "PD-1".into(),
        headline: "TEST, not a real warning".into(),
        ended: false,
    });
    let warned = data(Event::Tsunami, &warned, "Home", "https://site.example", "");
    for (name, preset) in PRESETS {
        let message = template::message(preset, &warned).unwrap();
        assert!(message.contains("TEST, not a real warning"), "{name}");
    }
    assert_eq!(
        discord["embeds"][0]["description"],
        "22 Dec 2026, 16:30 WIB\n48 km deep\nFelt III Bengkunat\nFelt II-III Liwa\nFelt II-III Ile Ape"
            .replace("22 Dec 2026, 16:30 WIB", &wib_text(NOW - 3 * MINUTE))
    );
    assert_eq!(
        discord["embeds"][0]["title"],
        "147 km southwest of Bandar Lampung"
    );
}

#[test]
fn time_in_wib() {
    assert_eq!(
        wib_text(crate::time::parse_utc("2026-12-22T09:30:16.535Z").unwrap()),
        "22 Dec 2026, 16:30 WIB"
    );
    assert_eq!(
        wib_text(crate::time::parse_utc("2026-12-31T18:05:00.000Z").unwrap()),
        "1 Jan 2027, 01:05 WIB"
    );
}

#[test]
fn one_message_per_quake_and_one_more_for_a_tsunami() {
    let mut dog = dog();
    let mut q = quake("20261222163016", Some(5.1));
    assert!(dog.look([&q], NOW));
    assert!(!dog.look([&q], NOW), "the same list again");
    // BMKG lists it under a second id, and then only under that one
    q.wib_ids = vec!["20261222163016".into()];
    q.id = "bmg2026yzik".into();
    assert!(!dog.look([&q], NOW));
    q.wib_ids.clear();
    q.mag = Some(5.4);
    assert!(!dog.look([&q], NOW));
    q.tsunami = Some(Tsunami {
        subject: "PD-1".into(),
        headline: "h".into(),
        ended: false,
    });
    assert!(dog.look([&q], NOW));
    assert!(!dog.look([&q], NOW));
    assert_eq!(events(&dog), [Event::Quake, Event::Tsunami]);
}

#[test]
fn only_new_quakes_in_the_area_that_are_strong_enough() {
    let tells = |change: &dyn Fn(&mut Quake)| {
        let mut q = quake("bmg2026aaaa", Some(4.0));
        change(&mut q);
        dog().look([&q], NOW)
    };
    assert!(tells(&|_| ()));
    assert!(!tells(&|q| q.mag = Some(3.9)));
    assert!(!tells(&|q| q.mag = None));
    assert!(!tells(&|q| q.lon = 111.0));
    assert!(!tells(&|q| q.time = NOW - 31 * MINUTE));
    assert!(
        !tells(&|q| q.first_seen = NOW - 2 * HOUR),
        "seen before the alert was made"
    );
    // the magnitude comes later
    let (mut dog, mut q) = (dog(), quake("bmg2026aaaa", None));
    assert!(!dog.look([&q], NOW));
    q.mag = Some(4.4);
    assert!(dog.look([&q], NOW));
}

#[test]
fn switched_off_is_silent_and_starts_afresh() {
    let mut dog = dog();
    dog.put("watch001", wanted(|w| w["on"] = false.into()), &[sample()], NOW)
        .unwrap();
    assert!(!dog.watches() && !dog.look([&quake("bmg2026aaaa", Some(6.0))], NOW));
    dog.put("watch001", wanted(|_| ()), &[sample()], NOW + 1).unwrap();
    assert!(
        !dog.look([&quake("bmg2026aaaa", Some(6.0))], NOW + 1),
        "it was there before"
    );
}

#[test]
fn areas() {
    let across = Area::Box {
        west: 170.0,
        south: -5.0,
        east: 190.0,
        north: 5.0,
    };
    assert!(
        across.contains((0.0, -175.0)) && across.contains((0.0, 175.0)) && !across.contains((0.0, 165.0))
    );
    let near = Area::Near {
        lat: -6.2,
        lon: 106.8,
    };
    assert!(near.contains((-6.261, 104.235)) && !near.contains((-6.2, 103.9)));
    assert!(
        !Area::Box {
            west: 5.0,
            south: 0.0,
            east: 1.0,
            north: 1.0
        }
        .usable()
    );
}

#[test]
fn failed_messages_are_tried_again_and_then_given_up() {
    let mut dog = dog();
    dog.look([&quake("bmg2026aaaa", Some(5.0))], NOW);
    let bad = || Sent {
        at: Some(NOW),
        ok: false,
        note: "status 500".into(),
    };
    let mut now = NOW;
    for wait in RETRY {
        let task = dog.due(now).pop().unwrap();
        dog.done(&task, bad(), true, now);
        assert!(!dog.has_due(now + wait - 1) && dog.has_due(now + wait));
        now += wait;
    }
    let task = dog.due(now).pop().unwrap();
    dog.done(&task, bad(), true, now);
    assert!(dog.tasks.is_empty());
    // a refusal is final at once
    let mut dog = self::dog();
    dog.look([&quake("bmg2026aaaa", Some(5.0))], NOW);
    let task = dog.due(NOW).pop().unwrap();
    dog.done(&task, bad(), false, NOW);
    assert!(dog.tasks.is_empty() && !dog.get("watch001").unwrap().hooks[0].last.as_ref().unwrap().ok);
}

#[test]
fn up_to_three_webhooks_each_with_its_own_message() {
    let hooks = |n: usize| {
        let all: Vec<Value> = (0..n)
            .map(|i| json!({ "id": format!("hook000{i}"), "address": "https://a.example/x", "template": "{\"n\":1}" }))
            .collect();
        wanted(|w| w["hooks"] = all.into())
    };
    let mut dog = Watchdog::default();
    assert!(dog.put("watch001", hooks(0), &[sample()], 0).is_err());
    assert!(dog.put("watch001", hooks(4), &[sample()], 0).is_err());
    dog.put("watch001", hooks(3), &[sample()], 0).unwrap();
    dog.look([&quake("bmg2026aaaa", Some(5.0))], NOW);
    assert_eq!(dog.due(NOW).len(), 3);
}

#[test]
fn an_address_is_kept_but_never_given_out() {
    let mut dog = dog();
    let shown = dog.shown().to_string();
    assert!(shown.contains("hooks.example/…1234") && !shown.contains("abcd"));
    let keep = |id: &str| wanted(|w| w["hooks"] = json!([{ "id": id, "template": "{}" }]));
    dog.put("watch001", keep("hook0001"), &[sample()], NOW).unwrap();
    assert_eq!(
        dog.get("watch001").unwrap().hooks[0].address,
        "https://hooks.example/abcd1234"
    );
    assert!(dog.put("watch001", keep("hook0002"), &[sample()], NOW).is_err());
    assert!(
        dog.put("watch002", keep("hook0001"), &[sample()], NOW).is_err(),
        "not from another alert"
    );
}

#[test]
fn what_is_refused() {
    for bad in [
        "http://a.example/x",
        "https://localhost/x",
        "https://10.0.0.1/x",
        "https://a.example@b/x",
        "https://a.example:8080/",
        "https://",
        "https://a.example/x y",
        "ftp://a.example",
        "https://[::1]/",
    ] {
        assert!(!is_address(bad), "{bad}");
    }
    assert!(is_address("https://discord.com/api/webhooks/1/a-b_c?wait=true"));
    let refused =
        |change: &dyn Fn(&mut Value)| dog().put("watch001", wanted(change), &[sample()], NOW).is_err();
    assert!(refused(&|w| w["name"] = " ".into()));
    assert!(refused(&|w| w["minMag"] = 11.into()));
    assert!(refused(&|w| w["hooks"][0]["template"] = "{{ nope }}".into()));
    assert!(refused(&|w| w["hooks"][0]["template"] = "not json".into()));
    assert!(is_id("abcd1234") && !is_id("preview") && !is_id("a/b/c/d/e"));
}

#[test]
fn it_survives_storage() {
    let mut dog = dog();
    dog.look([&quake("bmg2026aaaa", Some(5.0))], NOW);
    assert_eq!(
        serde_json::from_str::<Watchdog>(&serde_json::to_string(&dog).unwrap()).unwrap(),
        dog
    );
}
