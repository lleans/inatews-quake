use super::*;
use crate::catalog::{AlertSource, Catalog, QuakeSource};
use crate::feeds::Inner;
use crate::model::{
    PlaceLang, Tsunami, TsunamiGauge, TsunamiLevel, TsunamiMaps, TsunamiMessage, TsunamiZone,
};
use crate::tsunami::{Message, Tsunamis};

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
        revised: false,
    }
}

fn sample() -> Value {
    data(
        None,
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

fn silent(_: &Quake) -> Option<Warned> {
    None
}

/// BMKG's level for one coast, and what one gauge measured.
fn warned(level: TsunamiLevel, height: Option<f64>) -> Option<Warned> {
    let gauge = |height| TsunamiGauge {
        name: "MAUROLE-ENDE".into(),
        lat: -8.5,
        lon: 121.8,
        height,
        at: None,
    };
    Some(Warned {
        ended: false,
        ids: vec!["20260815050037".into()],
        message: TsunamiMessage {
            wib_id: "20260815050037".into(),
            stage: "PD-1".into(),
            sent_at: None,
            headline: "h".into(),
            mag: None,
            lat: -8.4,
            lon: 121.4,
            maps: TsunamiMaps::default(),
            zones: vec![TsunamiZone {
                province: "NTT".into(),
                district: "ENDE".into(),
                level,
                arrival_at: None,
            }],
            gauges: height.map(gauge).into_iter().collect(),
        },
    })
}

fn events(dog: &Watchdog) -> Vec<Event> {
    dog.tasks.iter().map(|t| t.event).collect()
}

/// What a quake of the list says about BMKG's warning.
fn tsunami_of(headline: &str, ended: bool) -> Option<Tsunami> {
    Some(Tsunami {
        subject: "PD".into(),
        headline: headline.into(),
        ended,
    })
}

#[test]
fn every_preset_is_valid_with_and_without_details() {
    let mut bare = quake("bmg2026yzik", None);
    (bare.depth, bare.felt) = (None, None);
    let bare = data(None, &bare, "a \"b\" \\", "https://site.example", "");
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
    let warned = data(
        Some((News::Test, None)),
        &warned,
        "Home",
        "https://site.example",
        "",
    );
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
fn the_longest_headline_leaves_room_for_the_rest() {
    // BMKG names every gauge: after the quake off Kamchatka that made 1,035 characters
    let file = include_bytes!("../../tests/samples/last30tsunamievent.xml");
    let messages = crate::feeds::tsunami_list(file).unwrap();
    let mut headlines: Vec<String> = messages.into_iter().map(|(m, _)| m.alert.headline).collect();
    headlines.sort_by_key(|h| h.chars().count());
    let length = |text: &Value| text.as_str().unwrap().chars().count();
    // the rest as long as it was ever, or can be
    let mut q = quake("20250730204329", Some(8.7));
    (q.place, q.depth) = ("x".repeat(200), None);
    let mut warned = warned(TsunamiLevel::Waspada, Some(11.25)).unwrap();
    warned.message.gauges[0].name = "MELONGUANE-KEPULUANTALAUD".into();
    let mut message = |headline: &str, preset: usize| {
        q.tsunami = tsunami_of(headline, false);
        let news = Some((News::Measured, Some(&warned)));
        let mut data = data(
            news,
            &q,
            "Home",
            "https://quake.lleans.dev",
            "https://qu.ax/abcde.png",
        );
        data["distance"] = "1234 km northwest of San Cristobal de Las Casas".into();
        let message = template::message(PRESETS[preset].1, &data).unwrap();
        serde_json::from_str::<Value>(&message).unwrap()
    };
    let longest = headlines.pop().unwrap();
    assert_eq!(longest.chars().count(), 1035);
    let telegram = message(&longest, 3);
    assert!(
        length(&telegram["caption"]) <= 1024,
        "{}",
        length(&telegram["caption"])
    );
    let discord = message(&longest, 1);
    assert!(length(&discord["content"]) <= 2000);
    assert!(length(&discord["embeds"][0]["title"]) <= 256);
    // cut between two gauges, and never for a tsunami in Indonesia
    let caption = telegram["caption"].as_str().unwrap();
    assert!(
        caption.contains(" KUSHIRO,JEPANG(08:30WIB)0.1m…\nExpected: under 0.5 m\n"),
        "{caption}"
    );
    let near = |h: &&String| !h.contains("KAMCHATKA");
    assert!(headlines.iter().filter(near).all(|h| headline(h) == *h));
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
    assert!(dog.look([&q], silent, NOW));
    assert!(!dog.look([&q], silent, NOW), "the same list again");
    // BMKG lists it under a second id, and then only under that one
    q.wib_ids = vec!["20261222163016".into()];
    q.id = "bmg2026yzik".into();
    assert!(!dog.look([&q], silent, NOW));
    q.wib_ids.clear();
    q.mag = Some(5.4);
    assert!(!dog.look([&q], silent, NOW));
    assert_eq!(events(&dog), [Event::Quake]);
    dog.tasks.clear(); // sent
    q.tsunami = Some(Tsunami {
        subject: "PD-1".into(),
        headline: "h".into(),
        ended: false,
    });
    assert!(dog.look([&q], silent, NOW));
    assert!(!dog.look([&q], silent, NOW));
    assert_eq!(events(&dog), [Event::Tsunami]);
}

/// bmg2026ysyi and bmg2026ysyh, 0.1 s and 1 km apart. Nothing in BMKG's files joins them.
#[test]
fn a_quake_that_the_list_has_under_two_ids_is_told_once() {
    let mut twice = crate::feeds::quake_list(include_bytes!("../../tests/samples/gempaQL.json")).unwrap();
    twice.retain(|q| ["bmg2026ysyi", "bmg2026ysyh"].contains(&q.id.as_str()));
    let now = twice[1].time + 2 * MINUTE;
    let whole = json!({ "kind": "box", "west": 90, "south": -15, "east": 145, "north": 10 });
    let alert = wanted(|w| (w["area"], w["minMag"]) = (whole, 2.into()));
    let mut dog = Watchdog::default();
    dog.put("watch001", alert, &[sample()], now - HOUR).unwrap();
    let (mut together, mut catalog) = (dog.clone(), Catalog::default());
    // one after the other, with a restart between
    catalog.add_quakes(QuakeSource::Newest, vec![twice[0].clone()], 1, now);
    assert!(dog.look(catalog.list(0, 0.0), silent, now));
    let mut dog: Watchdog = serde_json::from_str(&serde_json::to_string(&dog).unwrap()).unwrap();
    catalog.add_quakes(QuakeSource::Newest, twice, 2, now + MINUTE);
    assert_eq!(catalog.list(0, 0.0).len(), 2);
    assert!(!dog.look(catalog.list(0, 0.0), silent, now + MINUTE));
    // both at once
    assert!(together.look(catalog.list(0, 0.0), silent, now + MINUTE));
    assert_eq!((dog.tasks.len(), together.tasks.len()), (1, 1));
}

#[test]
fn how_near_and_how_strong_a_second_entry_may_be() {
    let told = quake("bmg2026aaaa", Some(5.0));
    let tells = |change: &dyn Fn(&mut Quake)| {
        let mut dog = dog();
        assert!(dog.look([&told], silent, NOW));
        let mut other = quake("bmg2026bbbb", Some(5.0));
        change(&mut other);
        dog.look([&told, &other], silent, NOW + 1)
    };
    // 49 km, and 51
    assert!(!tells(
        &|q| (q.lat, q.time) = (told.lat + 0.44, told.time + 10 * SECOND)
    ));
    assert!(!tells(&|q| q.time = told.time - 10 * SECOND));
    assert!(tells(&|q| q.lat = told.lat + 0.46));
    assert!(tells(&|q| q.time = told.time + 10 * SECOND + 1));
    assert!(tells(&|q| q.time = told.time - 10 * SECOND - 1));
    // so much stronger is news, whatever it is, and so is a warning
    assert!(!tells(&|q| q.mag = Some(5.9)));
    assert!(tells(&|q| q.mag = Some(6.0)));
    assert!(tells(&|q| q.tsunami = tsunami_of("h", false)));
}

#[test]
fn a_second_entry_is_compared_with_where_the_first_is_by_now() {
    let mut first = quake("bmg2026aaaa", Some(7.2));
    let mut dog = dog();
    assert!(dog.look([&first], silent, NOW));
    // BMKG's first solution was 90 km and 14 s off
    (first.lat, first.time) = (first.lat + 0.8, first.time + 14 * SECOND);
    revise(&mut first, 8.2, NOW + MINUTE);
    assert!(!dog.look([&first], silent, NOW + MINUTE));
    let mut second = Quake {
        id: "bmg2026bbbb".into(),
        mag: None,
        ..first.clone()
    };
    assert!(!dog.look([&first, &second], silent, NOW + MINUTE));
    let mut same = dog.clone();
    second.mag = Some(8.1);
    assert!(!same.look([&first, &second], silent, NOW + 2 * MINUTE));
    // it is that quake now, whatever becomes of it
    (second.lat, second.mag) = (second.lat - 1.6, Some(8.8));
    assert!(!same.look([&second], silent, NOW + 3 * MINUTE));
    // the message was about an M7.2
    (second.lat, second.mag) = (first.lat, Some(8.2));
    assert!(dog.look([&first, &second], silent, NOW + 2 * MINUTE));
}

#[test]
fn a_tsunami_is_followed_until_it_ends() {
    use TsunamiLevel::{Awas, Siaga, Waspada};
    let mut dog = dog();
    let mut q = quake("20260815050037", Some(7.0));
    let mut say = |level, height, ended, now| {
        q.tsunami = tsunami_of("h", ended);
        let warned = |_: &Quake| warned(level, height).map(|w| Warned { ended, ..w });
        let new = dog.look([&q], warned, now);
        assert!(!dog.look([&q], warned, now), "said twice");
        let task = dog.tasks.pop();
        assert_eq!(task.is_some(), new);
        task.map(|t| (t.event, t.news))
    };
    let news = |news| Some((Event::Tsunami, news));
    // as off Flores in August 2026
    assert_eq!(say(Waspada, None, false, NOW), news(News::First));
    assert_eq!(say(Siaga, None, false, NOW), news(News::Raised));
    assert_eq!(say(Siaga, Some(0.36), false, NOW), news(News::Measured));
    assert_eq!(say(Siaga, Some(0.94), false, NOW), news(News::Measured));
    assert_eq!(say(Siaga, Some(1.0), false, NOW), None, "hardly higher");
    assert_eq!(say(Waspada, Some(1.0), false, NOW), None, "lowered");
    assert_eq!(say(Siaga, Some(1.0), false, NOW), None, "back to what was told");
    assert_eq!(say(Awas, Some(1.0), false, NOW), news(News::Raised));
    assert_eq!(say(Awas, Some(1.0), true, NOW + 20 * HOUR), news(News::Ended));
    assert_eq!(
        say(Waspada, None, false, NOW + 20 * HOUR),
        news(News::First),
        "warned again"
    );
    assert_eq!(say(Siaga, None, false, NOW + 25 * HOUR), None, "too old");
}

#[test]
fn a_warning_in_force_is_told_however_late_the_quake_or_the_alert_came() {
    let told = |change: &dyn Fn(&mut Quake)| {
        let mut q = quake("bmg2026aaaa", Some(7.6));
        (q.time, q.tsunami) = (NOW - 5 * HOUR, tsunami_of("h", false));
        change(&mut q);
        let mut dog = dog();
        let warned = |q: &Quake| {
            let ended = q.tsunami.as_ref()?.ended;
            warned(TsunamiLevel::Siaga, Some(0.94)).map(|w| Warned { ended, ..w })
        };
        let mut look = || dog.look([&q], warned, NOW);
        let new = look();
        assert!(!look(), "said twice");
        let task = dog.tasks.pop();
        assert_eq!(task.is_some(), new);
        task.map(|t| (t.event, t.news))
    };
    let news = Some((Event::Tsunami, News::First));
    assert_eq!(told(&|_| ()), news, "BMKG could not be reached for hours");
    assert_eq!(
        told(&|q| q.first_seen = NOW - 2 * HOUR),
        news,
        "it was there before the alert"
    );
    // a warning that is over is none, and does not turn the old quake into a new one
    assert_eq!(told(&|q| q.tsunami = tsunami_of("h", true)), None);
    assert_eq!(told(&|q| q.tsunami = None), None);
    assert_eq!(told(&|q| q.mag = Some(3.7)), None);
    assert_eq!(told(&|q| q.lon = 111.0), None);
    assert_eq!(told(&|q| q.time = NOW - 25 * HOUR), None);
}

#[test]
fn a_warning_is_told_once_whatever_bmkg_revises() {
    let (first, second) = ("20260815050037", "20260815050954");
    let mut dog = dog();
    let mut q = quake(first, Some(7.0));
    (q.wib_ids, q.tsunami) = (vec![first.into()], tsunami_of("h", false));
    let warned = |_: &Quake| warned(TsunamiLevel::Siaga, None);
    assert!(dog.look([&q], warned, NOW));
    // listed under another id, then with the next message under a third, with a restart between
    q.id = "bmg2026pzzz".into();
    assert!(!dog.look([&q], warned, NOW));
    let mut dog: Watchdog = serde_json::from_str(&serde_json::to_string(&dog).unwrap()).unwrap();
    (q.id, q.wib_ids) = ("bmg2026pzzy".into(), vec![second.into(), first.into()]);
    assert!(!dog.look([&q], warned, NOW));
    // a hasty origin time was 20 s off, and what was told is forgotten after a day
    q.time += 20 * SECOND;
    for minutes in 0..48 * 60 {
        assert!(!dog.look([&q], warned, NOW + minutes * MINUTE), "{minutes} min");
    }
    assert!(dog.told.is_empty());
}

#[test]
fn a_tsunami_is_told_once_when_the_list_has_its_quake_twice() {
    // BMKG gave the quake a new id. The old one stays in the list for a while, and its messages are split between them.
    let (first, second, last) = ("20260815050037", "20260815050954", "20260815073130");
    let entry = |id: &str, message: &str, ended| Quake {
        wib_ids: vec![message.into()],
        tsunami: tsunami_of("h", ended),
        ..quake(id, Some(7.6))
    };
    let says = |ids: &[&str], level, ended| {
        let mut now = warned(level, None).unwrap();
        now.message.wib_id = ids[ids.len() - 1].into();
        (now.ids, now.ended) = (ids.iter().map(|id| id.to_string()).collect(), ended);
        move |_: &Quake| Some(now.clone())
    };
    let (old, new) = (
        entry("bmg2026pzzz", first, false),
        entry("bmg2026qaaa", second, false),
    );
    let mut dog = dog();
    let mut said = |quakes: &[&Quake], says: &dyn Fn(&Quake) -> Option<Warned>| {
        // at every look, whichever comes first
        for _ in 0..2 {
            dog.look(quakes.iter().copied(), says, NOW);
            dog.look(quakes.iter().rev().copied(), says, NOW);
        }
        let tasks = std::mem::take(&mut dog.tasks);
        tasks.into_iter().map(|t| (t.news, t.quake)).collect::<Vec<_>>()
    };
    // both were told as quakes before the warning, as they were far apart then
    let (mut before, mut after) = (old.clone(), new.clone());
    (before.tsunami, after.tsunami) = (None, None);
    (before.wib_ids, after.wib_ids) = (Vec::new(), Vec::new());
    before.lat -= 1.0;
    assert_eq!(said(&[&before, &after], &silent).len(), 2);

    use TsunamiLevel::{Siaga, Waspada};
    let one = |news, message: &str| vec![(news, message.to_string())];
    assert_eq!(
        said(&[&old, &after], &says(&[first], Waspada, false)),
        one(News::First, first)
    );
    // from here on the message is about BMKG's newest, whichever entry has it
    let both = says(&[first, second], Siaga, false);
    assert_eq!(said(&[&old, &new], &both), one(News::Raised, second));
    let new = entry("bmg2026qaaa", last, true);
    let over = says(&[first, second, last], Siaga, true);
    assert_eq!(said(&[&old, &new], &over), one(News::Ended, last));
    // an alert that is made now has nothing to tell, although the old entry never heard of the end
    assert!(!self::dog().look([&old], &over, NOW + 5 * HOUR));
}

/// BMKG warns before its list has the great quake. That may have a small one from minutes before.
#[test]
fn a_first_warning_is_not_about_a_small_quake_just_before() {
    // of 15 August 2026, off Flores
    let first = "20260815050037";
    let file = include_bytes!("../../tests/samples/last30tsunamievent.xml");
    let struck = crate::time::parse_utc("2026-08-14T21:58:24.000Z").unwrap();
    let listed = |id: &str, before: Ms, lat, mag| Inner {
        id: id.into(),
        time: struck - before,
        lat,
        lon: 121.39,
        depth: Some(15.0),
        mag: Some(mag),
        place: "Flores Region, Indonesia".into(),
        reviewed: None,
        phases: None,
    };
    for (small, min_mag, before) in [(5.6, 4, vec![(Event::Quake, 5.6)]), (2.6, 5, vec![])] {
        let mut dog = Watchdog::default();
        let flores = json!({ "kind": "box", "west": 118, "south": -11, "east": 124, "north": -6 });
        let alert = wanted(|w| (w["area"], w["minMag"]) = (flores, min_mag.into()));
        dog.put("watch001", alert, &[sample()], struck - HOUR).unwrap();
        let (mut catalog, mut tsunamis) = (Catalog::default(), Tsunamis::default());
        // every message with the quake that it is about by then
        let mut said = |catalog: &Catalog, tsunamis: &Tsunamis, now| {
            dog.look(catalog.list(0, 0.0), |q| tsunamis.about(&q.wib_ids), now);
            let tasks = std::mem::take(&mut dog.tasks).into_iter();
            tasks
                .map(|t| (t.event, catalog.find(&t.quake).unwrap().0.mag.unwrap()))
                .collect::<Vec<_>>()
        };
        // 170 s earlier and 40 km away
        let now = struck + MINUTE;
        let quake = listed("bmg2026pzaa", 170 * SECOND, -8.05, small);
        catalog.add_quakes(QuakeSource::Newest, vec![quake], 1, now);
        assert_eq!(said(&catalog, &tsunamis, now), before);

        let now = now + MINUTE;
        let mut warnings = crate::feeds::tsunami_list(file).unwrap();
        warnings.retain(|(record, _)| record.alert.wib_id == first);
        let records = warnings.iter().map(|(record, _)| record.clone()).collect();
        catalog.add_alerts(AlertSource::Newest, records, 2, now);
        tsunamis.add(
            warnings.into_iter().map(|(r, w)| Message::new(&r, w)).collect(),
            2,
        );
        assert_eq!(said(&catalog, &tsunamis, now), [(Event::Tsunami, 7.0)]);

        // the great one takes the warning over, and nothing is told again
        let now = now + MINUTE;
        let quake = listed("bmg2026pzzz", 0, -8.41, 7.7);
        catalog.add_quakes(QuakeSource::Newest, vec![quake], 3, now);
        assert_eq!(catalog.find(first).unwrap().0.id, "bmg2026pzzz");
        assert!(catalog.find("bmg2026pzaa").unwrap().0.tsunami.is_none());
        assert_eq!(said(&catalog, &tsunamis, now), []);
    }
}

const BROKEN: &str = "hook0001";
const FINE: &str = "hook0002";

/// Sends all that is due. What the broken webhook does not take waits for another try.
fn send(dog: &mut Watchdog, now: Ms) {
    for task in dog.due(now) {
        let sent = Sent {
            at: Some(now),
            ok: task.hook != BROKEN,
            note: String::new(),
        };
        dog.done(&task, sent, true, now);
    }
}

#[test]
fn what_still_waits_gives_way_to_newer_news() {
    use TsunamiLevel::{Siaga, Waspada};
    let mut dog = Watchdog::default();
    let hook = |id| json!({ "id": id, "address": "https://a.example/x", "template": "{}" });
    let two = wanted(|w| w["hooks"] = json!([hook(BROKEN), hook(FINE)]));
    dog.put("watch001", two, &[sample()], NOW - HOUR).unwrap();
    let mut q = quake("bmg2026aaaa", Some(7.0));
    let mut other = quake("bmg2026bbbb", Some(5.0));
    other.time -= MINUTE;
    let waiting = |dog: &Watchdog| -> Vec<(String, String, News)> {
        let tasks = dog.tasks.iter();
        tasks.map(|t| (t.hook.clone(), t.quake.clone(), t.news)).collect()
    };
    let row = |hook: &str, id: &str, news| (hook.to_string(), id.to_string(), news);
    let about = |hook, news| row(hook, "20260815050037", news);
    let others = || row(BROKEN, "bmg2026bbbb", News::First);

    assert!(dog.look([&q, &other], silent, NOW));
    send(&mut dog, NOW);
    assert_eq!(waiting(&dog), [row(BROKEN, "bmg2026aaaa", News::First), others()]);

    // the warning says all that the message about the quake would have; that about the other quake stays
    q.tsunami = tsunami_of("h", false);
    assert!(dog.look([&q, &other], |_| warned(Waspada, None), NOW + 1));
    let first = [others(), about(BROKEN, News::First), about(FINE, News::First)];
    assert_eq!(waiting(&dog), first);
    send(&mut dog, NOW + 1);

    // who heard nothing yet must not hear first that it was raised, or what was measured
    assert!(dog.look([&q, &other], |_| warned(Siaga, None), NOW + 2));
    let raised = [others(), about(BROKEN, News::First), about(FINE, News::Raised)];
    assert_eq!(waiting(&dog), raised);
    send(&mut dog, NOW + 2);
    assert!(dog.look([&q, &other], |_| warned(Siaga, Some(0.4)), NOW + 3));
    let measured = [others(), about(BROKEN, News::First), about(FINE, News::Measured)];
    assert_eq!(waiting(&dog), measured);
    send(&mut dog, NOW + 3);

    let over = |_: &Quake| warned(Siaga, Some(0.4)).map(|w| Warned { ended: true, ..w });
    assert!(dog.look([&q, &other], over, NOW + 4));
    let ended = [others(), about(BROKEN, News::Ended), about(FINE, News::Ended)];
    assert_eq!(waiting(&dog), ended);
}

#[test]
fn a_message_that_fails_after_newer_news_is_not_tried_again() {
    let mut dog = dog();
    let mut q = quake("bmg2026aaaa", Some(7.0));
    q.tsunami = tsunami_of("h", false);
    let warned = |ended| move |_: &Quake| warned(TsunamiLevel::Siaga, None).map(|w| Warned { ended, ..w });
    assert!(dog.look([&q], warned(false), NOW));
    let on_its_way = dog.due(NOW).pop().unwrap();
    assert!(dog.look([&q], warned(true), NOW + 1), "one goes and one comes");
    let failed = Sent {
        at: Some(NOW),
        ok: false,
        note: "status 503".into(),
    };
    dog.done(&on_its_way, failed, true, NOW + 2);
    let news: Vec<News> = dog.tasks.iter().map(|t| t.news).collect();
    assert_eq!(news, [News::Ended]);
}

#[test]
fn a_warning_goes_before_the_other_quakes() {
    // when BMKG answers again after a break, many come at once, the newest first
    let mut quakes: Vec<Quake> = (0..20)
        .map(|i| quake(&format!("bmg2026aa{i}"), Some(5.0)))
        .collect();
    (0..).zip(&mut quakes).for_each(|(i, q)| q.time -= i * MINUTE);
    let mut main = quake("bmg2026zzzz", Some(7.6));
    (main.time, main.tsunami) = (NOW - 40 * MINUTE, tsunami_of("h", false));
    quakes.push(main);
    let mut dog = dog();
    assert!(dog.look(&quakes, silent, NOW));
    assert_eq!(dog.tasks.len(), 21);
    assert_eq!(dog.due(NOW)[0].quake, "bmg2026zzzz");
}

#[test]
fn what_a_template_sees_of_a_tsunami() {
    let mut q = quake("20260815050037", Some(7.7));
    let see = |q: &Quake, news, warned: Option<Warned>| {
        data(
            Some((news, warned.as_ref())),
            q,
            "Home",
            "https://site.example",
            "",
        )["tsunami"]
            .clone()
    };
    assert_eq!(see(&q, News::First, None), Value::Null);
    q.tsunami = Some(Tsunami {
        subject: "Warning Tsunami PD-3.4".into(),
        headline: "h".into(),
        ended: false,
    });
    assert_eq!(
        see(&q, News::Measured, warned(TsunamiLevel::Siaga, Some(0.94))),
        json!({ "news": "Measured at the coast", "headline": "h", "subject": "Warning Tsunami PD-3.4",
            "expected": "0.5\u{2013}3 m", "measured": "0.94 m at Maurole-Ende", "ended": false })
    );
    let bare = see(&q, News::First, None);
    assert_eq!(
        (&bare["expected"], &bare["measured"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(gauge_name("MANADO,INDONESIA"), "Manado");
    // what was stored before there was more than one tsunami message
    let old = json!({ "watch": "watch001", "ids": ["a"], "at": NOW, "tsunami": true });
    assert_eq!(serde_json::from_value::<Told>(old).unwrap().step, 0);
}

#[test]
fn only_new_quakes_in_the_area_that_are_strong_enough() {
    let tells = |change: &dyn Fn(&mut Quake)| {
        let mut q = quake("bmg2026aaaa", Some(4.0));
        change(&mut q);
        dog().look([&q], silent, NOW)
    };
    assert!(tells(&|_| ()));
    assert!(!tells(&|q| q.mag = Some(3.7)));
    assert!(!tells(&|q| q.mag = None));
    assert!(!tells(&|q| q.lon = 111.0));
    assert!(!tells(&|q| q.time = NOW - 31 * MINUTE));
    assert!(
        !tells(&|q| q.first_seen = NOW - 2 * HOUR),
        "seen before the alert was made"
    );
    // the magnitude comes later
    let (mut dog, mut q) = (dog(), quake("bmg2026aaaa", None));
    assert!(!dog.look([&q], silent, NOW));
    q.mag = Some(4.4);
    assert!(dog.look([&q], silent, NOW));
}

/// Off Java on 25 December 2026 (bmg2026zeyz): BMKG's first value was just below the alert's minimum, and its revision
/// came 17 minutes after the quake.
#[test]
fn a_first_value_just_below_the_minimum_is_told_at_the_first_look() {
    let ends_at = |last: f64| {
        let mut dog = dog(); // from M4
        let mut q = quake("bmg2026zeyz", Some(3.9));
        q.time = NOW - 2 * MINUTE;
        let mut news = vec![dog.look([&q], silent, NOW)];
        (q.mag, q.revised) = (Some(last), true);
        news.extend([15, 16, 60].map(|minutes| dog.look([&q], silent, NOW + minutes * MINUTE)));
        assert_eq!(events(&dog), [Event::Quake]);
        news
    };
    assert_eq!(ends_at(4.1), [true, false, false, false]);
    assert_eq!(
        ends_at(3.6),
        [true, false, false, false],
        "it ends below the minimum"
    );
}

#[test]
fn only_the_first_value_counts_from_below_the_minimum_at_every_step() {
    let margin = (EARLY * 10.0).round() as i32;
    // in tenths: the slider's steps from 2.0 to 7.0, and one that is no step
    for min in (4..=14).map(|half| half * 5).chain([42]) {
        let told = |tenths: i32, revised| {
            // as BMKG writes it
            let value = |tenths: i32| format!("{}.{}", tenths / 10, tenths % 10).parse::<f64>().unwrap();
            let mut dog = Watchdog::default();
            let alert = wanted(|w| w["minMag"] = value(min).into());
            dog.put("watch001", alert, &[sample()], NOW - HOUR).unwrap();
            let mut q = quake("bmg2026aaaa", Some(value(tenths)));
            q.revised = revised;
            dog.look([&q], silent, NOW)
        };
        assert!(told(min - margin, false), "first value, {min} tenths");
        assert!(!told(min - margin - 1, false), "first value, {min} tenths");
        assert!(told(min, true), "revised, {min} tenths");
        assert!(!told(min - 1, true), "revised, {min} tenths");
    }
}

#[test]
fn a_quake_deeper_than_the_limit_is_silent_unless_a_tsunami_warning_is_in_force() {
    let told = |limit: Option<f64>, depth: Option<f64>, tsunami: Option<Tsunami>| {
        let mut dog = Watchdog::default();
        let alert = wanted(|w| w["maxDepth"] = limit.into());
        dog.put("watch001", alert, &[sample()], NOW - HOUR).unwrap();
        // the limit outlives a restart
        let mut dog: Watchdog = serde_json::from_str(&serde_json::to_string(&dog).unwrap()).unwrap();
        assert_eq!(dog.shown()[0]["maxDepth"], json!(limit));
        let mut q = quake("bmg2026aaaa", Some(5.0));
        (q.depth, q.tsunami) = (depth, tsunami);
        dog.look([&q], silent, NOW)
    };
    assert!(told(Some(100.0), Some(100.0), None), "at the limit");
    assert!(!told(Some(100.0), Some(100.5), None), "deeper");
    assert!(told(Some(100.0), None, None), "without a depth");
    assert!(told(None, Some(650.0), None), "no limit");
    assert!(
        told(Some(100.0), Some(650.0), tsunami_of("h", false)),
        "a warning in force"
    );
    assert!(
        !told(Some(100.0), Some(650.0), tsunami_of("h", true)),
        "a warning that is over"
    );
}

#[test]
fn a_quake_that_turns_out_shallower_is_told_then() {
    let mut dog = Watchdog::default();
    let alert = wanted(|w| w["maxDepth"] = 100.into());
    dog.put("watch001", alert, &[sample()], NOW - HOUR).unwrap();
    let mut q = quake("bmg2026aaaa", Some(5.0));
    q.depth = Some(130.0);
    assert!(!dog.look([&q], silent, NOW));
    q.depth = Some(90.0);
    assert!(dog.look([&q], silent, NOW + MINUTE));
    q.depth = Some(130.0);
    assert!(!dog.look([&q], silent, NOW + 2 * MINUTE), "told once");
}

#[test]
fn switched_off_is_silent_and_starts_afresh() {
    let mut dog = dog();
    dog.put("watch001", wanted(|w| w["on"] = false.into()), &[sample()], NOW)
        .unwrap();
    assert!(!dog.watches() && !dog.look([&quake("bmg2026aaaa", Some(6.0))], silent, NOW));
    dog.put("watch001", wanted(|_| ()), &[sample()], NOW + 1).unwrap();
    assert!(
        !dog.look([&quake("bmg2026aaaa", Some(6.0))], silent, NOW + 1),
        "it was there before"
    );
}

#[test]
fn what_still_waits_goes_when_the_alert_is_switched_off() {
    let mut dog = dog();
    let put = |dog: &mut Watchdog, id: &str, change: fn(&mut Value)| -> Vec<String> {
        dog.put(id, wanted(change), &[sample()], NOW).unwrap();
        dog.tasks.iter().map(|t| t.watch.clone()).collect()
    };
    put(&mut dog, "watch002", |_| ());
    assert!(dog.look([&quake("bmg2026aaaa", Some(5.0))], silent, NOW));
    let renamed = put(&mut dog, "watch001", |w| w["name"] = "Office".into());
    assert_eq!(renamed, ["watch001", "watch002"]);
    let off = put(&mut dog, "watch001", |w| w["on"] = false.into());
    assert_eq!(off, ["watch002"]);
    assert_eq!(
        dog.told.len(),
        2,
        "switched on again, it does not start with old news"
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
    dog.look([&quake("bmg2026aaaa", Some(5.0))], silent, NOW);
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
    dog.look([&quake("bmg2026aaaa", Some(5.0))], silent, NOW);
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
    dog.look([&quake("bmg2026aaaa", Some(5.0))], silent, NOW);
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
fn no_more_is_shown_than_the_host_and_four_characters() {
    for (address, shown) in [
        (
            "https://hooks.example:8443/secret/abcd1234",
            "hooks.example/…1234",
        ),
        ("HTTPS://Hooks.example/secret/abcd1234", "Hooks.example/…1234"),
        ("https://hooks.example?key=abcd1234", "hooks.example/…1234"),
        ("https://hooks.example:8443", "hooks.example/…8443"),
    ] {
        let mut dog = Watchdog::default();
        let alert = wanted(|w| w["hooks"][0]["address"] = address.into());
        dog.put("watch001", alert, &[sample()], NOW).unwrap();
        assert_eq!(dog.shown()[0]["hooks"][0]["address"], shown);
        assert_eq!(dog.get("watch001").unwrap().hooks[0].address, address);
    }
    // the message that is known to work goes by the host too
    for address in [
        "HTTPS://Discord.com/api/webhooks/1/x",
        "https://discord.com:443/x",
    ] {
        assert_eq!(standard(address), PRESETS[1].1);
    }
}

#[test]
fn what_is_refused() {
    for bad in [
        "http://a.example/x",
        "https://localhost/x",
        "https://localhost:8443/x",
        "https://10.0.0.1/x",
        "https://a.example@b/x",
        "https://user:pass@a.example/x",
        "https://us.er:1@a.example/x",
        "https://a.example:0/x",
        "https://a.example:65536/x",
        "https://a.example:/x",
        "https://a.example:+80/x",
        "https://a.example:80:80/x",
        "https://",
        "https:a.example/x",
        "https://a.example/x y",
        "ftp://a.example",
        "https://[::1]/",
    ] {
        assert!(!is_address(bad), "{bad}");
        let put = dog().put(
            "watch001",
            wanted(|w| w["hooks"][0]["address"] = bad.into()),
            &[],
            NOW,
        );
        let why = "Webhook 1: complete https:// address required.";
        assert_eq!(put, Err(why.to_string()), "{bad}");
    }
    for good in [
        "https://discord.com/api/webhooks/1/a-b_c?wait=true",
        "HTTPS://a.example/x",
        "https://a.example:1/x",
        "https://a.example:65535",
    ] {
        assert!(is_address(good), "{good}");
    }
    let refused =
        |change: &dyn Fn(&mut Value)| dog().put("watch001", wanted(change), &[sample()], NOW).is_err();
    assert!(refused(&|w| w["name"] = " ".into()));
    assert!(refused(&|w| w["minMag"] = 11.into()));
    assert!(refused(&|w| w["maxDepth"] = 0.into()) && refused(&|w| w["maxDepth"] = 1001.into()));
    assert!(refused(&|w| w["hooks"][0]["template"] = "{{ nope }}".into()));
    assert!(refused(&|w| w["hooks"][0]["template"] = "not json".into()));
    assert!(is_id("abcd1234") && !is_id("preview") && !is_id("a/b/c/d/e"));
}

#[test]
fn it_survives_storage() {
    let mut dog = dog();
    dog.look([&quake("bmg2026aaaa", Some(5.0))], silent, NOW);
    let dogs = [dog, posted(&quake("bmg2026aaaa", Some(5.0)))];
    for dog in dogs {
        let stored = serde_json::to_string(&dog).unwrap();
        assert_eq!(serde_json::from_str::<Watchdog>(&stored).unwrap(), dog);
    }
}

#[test]
fn what_was_stored_before_messages_were_edited_still_loads() {
    let stored = json!({
        "watches": [{
            "id": "watch001", "name": "Home", "area": { "kind": "near", "lat": -6.2, "lon": 106.8 },
            "minMag": 3.5, "on": true, "since": NOW - DAY, "hooks": [{
                "id": "hook0001", "address": "https://discord.com/api/webhooks/1/x", "template": "{}",
                "last": { "at": "2026-12-25T11:50:22.000Z", "ok": true, "note": "status 204" },
            }],
        }],
        "told": [{ "watch": "watch001", "ids": ["bmg2026aaaa"], "at": NOW, "tsunami": false,
            "step": 0, "highest": 0.0, "ended": false }],
        "tasks": [{ "watch": "watch001", "hook": "hook0001", "quake": "bmg2026aaaa", "event": "quake",
            "news": "first", "tries": 1, "at": NOW }],
    });
    let mut dog: Watchdog = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&dog).unwrap(),
        stored,
        "nothing to add while no message is followed"
    );
    // it has no id of what was sent, so that stays as it is
    let mut q = quake("bmg2026aaaa", Some(5.0));
    revise(&mut q, 4.6, NOW);
    assert!(!dog.follows(NOW) && dog.edits(&[&q], SITE, NOW + HOUR).is_empty());
    assert!(!dog.look([&q], silent, NOW));
    // nor its place, so that another one there is news
    q.id = "bmg2026bbbb".into();
    assert!(dog.look([&q], silent, NOW));
}

// ---- edits ----

const SITE: &str = "https://site.example";

fn sent(ok: bool) -> Sent {
    Sent {
        at: Some(NOW),
        ok,
        note: String::new(),
    }
}

impl Watchdog {
    /// As long as BMKG has published no list of stations.
    fn edits(&mut self, quakes: &[&Quake], site: &str, now: Ms) -> Vec<Edit> {
        self.outdated(quakes, |_| None, site, now)
    }
}

/// Discord takes all that is due. The id is that of the quake, for the tests.
fn post(dog: &mut Watchdog, quakes: &[&Quake], now: Ms) {
    for task in dog.due(now) {
        let watch = dog.get(&task.watch).unwrap().clone();
        let hook = watch.hooks.iter().find(|h| h.id == task.hook).unwrap();
        let quake = quakes.iter().find(|q| q.id == task.quake).unwrap();
        let says = says(hook, quake, &watch.name, SITE, None);
        let id = format!("at {}", quake.id);
        dog.posted(&task, &hook.address, id, says, stamp(quake, None), now);
        dog.done(&task, sent(true), false, now);
    }
}

/// An alert that told Discord of this quake just now.
fn posted(quake: &Quake) -> Watchdog {
    let mut dog = dog();
    assert!(dog.look([quake], silent, NOW));
    post(&mut dog, &[quake], NOW);
    assert!(dog.tasks.is_empty() && dog.follows(NOW));
    dog
}

fn revise(quake: &mut Quake, mag: f64, now: Ms) {
    (quake.mag, quake.updated_at, quake.revised) = (Some(mag), now, true);
}

#[test]
fn a_message_follows_what_bmkg_revises() {
    let mut q = quake("bmg2026aaaa", Some(5.0));
    let mut dog = posted(&q);
    assert!(dog.edits(&[&q], SITE, NOW + HOUR).is_empty(), "nothing is new");
    revise(&mut q, 4.6, NOW + 20 * SECOND);
    assert!(dog.edits(&[&q], SITE, NOW + 59 * SECOND).is_empty(), "too soon");
    let now = NOW + MINUTE;
    let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
    assert_eq!((edit.id.as_str(), edit.quake.mag), ("at bmg2026aaaa", Some(4.6)));
    assert_eq!((edit.hook.id.as_str(), edit.name.as_str()), ("hook0001", "Home"));
    dog.edited(&edit, Some(200), now);
    assert!(dog.edits(&[&q], SITE, now + HOUR).is_empty(), "said");
    revise(&mut q, 4.7, now + 10 * SECOND);
    assert!(
        dog.edits(&[&q], SITE, now + 59 * SECOND).is_empty(),
        "too soon again"
    );
    let edit = dog.edits(&[&q], SITE, now + MINUTE).pop().unwrap();
    dog.edited(&edit, Some(200), now + MINUTE);
    // the message shows nothing of this
    (q.phases, q.updated_at) = (Some(40), now + HOUR);
    assert!(dog.edits(&[&q], SITE, now + HOUR).is_empty());
    // below the minimum, and listed under another id
    revise(&mut q, 3.2, now + 2 * HOUR);
    (q.id, q.wib_ids) = ("bmg2026bbbb".into(), vec!["bmg2026aaaa".into()]);
    let edits = dog.edits(&[&q], SITE, now + 2 * HOUR);
    assert_eq!((edits.len(), edits[0].quake.mag), (1, Some(3.2)));
    assert!(!dog.look([&q], silent, now + 2 * HOUR), "never a second message");
}

#[test]
fn a_message_with_a_picture_gets_the_stations_that_bmkg_names() {
    let mut q = quake("bmg2026aaaa", Some(5.0));
    let mut dog = dog();
    let text = |w: &mut Value| w["hooks"][0]["template"] = "[\"M{{ mag }}\"]".into();
    dog.put("withouta", wanted(text), &[sample()], NOW - HOUR)
        .unwrap();
    assert!(dog.look([&q], silent, NOW));
    post(&mut dog, &[&q], NOW);
    let mut edited = |q: &Quake, version: i64, now: Ms| {
        let edits = dog.outdated(&[q], |_| Some(version), SITE, now);
        edits.iter().for_each(|edit| dog.edited(edit, Some(200), now));
        let mut watches: Vec<String> = edits.into_iter().map(|e| e.watch).collect();
        watches.sort();
        watches
    };
    // a version is the time of the upload in microseconds
    let list = NOW * 1000;
    assert_eq!(edited(&q, list, NOW + HOUR), ["watch001"]);
    assert!(
        edited(&q, list, NOW + 2 * HOUR).is_empty(),
        "it is on the picture"
    );
    assert_eq!(edited(&q, list + 1, NOW + 2 * HOUR), ["watch001"], "corrected");
    revise(&mut q, 5.1, NOW + 3 * HOUR);
    assert_eq!(edited(&q, list + 1, NOW + 3 * HOUR), ["watch001", "withouta"]);
    assert!(edited(&q, list + 1, NOW + 4 * HOUR).is_empty());
}

#[test]
fn a_message_that_was_sent_after_the_list_has_its_stations_already() {
    let q = quake("bmg2026aaaa", Some(5.0));
    let mut dog = dog();
    assert!(dog.look([&q], silent, NOW));
    let task = dog.due(NOW).pop().unwrap();
    let hook = dog.get("watch001").unwrap().hooks[0].clone();
    let says = says(&hook, &q, "Home", SITE, Some(7));
    dog.posted(&task, &hook.address, "77".into(), says, stamp(&q, Some(7)), NOW);
    let mut edits = |version: i64| dog.outdated(&[&q], |_| Some(version), SITE, NOW + HOUR).len();
    assert_eq!([edits(7), edits(8)], [0, 1]);
}

#[test]
fn a_message_is_followed_for_two_days() {
    let mut q = quake("bmg2026aaaa", Some(5.0));
    let mut dog = posted(&q);
    let mut other = quake("bmg2026bbbb", Some(5.0));
    other.time -= MINUTE;
    assert!(dog.look([&other], silent, NOW)); // told, but not at Discord
    revise(&mut q, 4.6, NOW + 47 * HOUR);
    dog.look([&q], silent, NOW + 47 * HOUR);
    assert_eq!(dog.told.len(), 1, "the other one is kept for a day");
    assert_eq!(dog.edits(&[&q], SITE, NOW + 47 * HOUR).len(), 1);
    assert!(dog.edits(&[&q], SITE, NOW + 48 * HOUR).is_empty() && !dog.follows(NOW + 48 * HOUR));
    dog.look([&q], silent, NOW + 48 * HOUR);
    assert!(dog.told.is_empty(), "not stored for longer");
}

#[test]
fn an_edit_that_fails_is_tried_again_and_a_deleted_message_is_left_alone() {
    let mut q = quake("bmg2026aaaa", Some(5.0));
    let mut dog = posted(&q);
    let mut now = NOW + HOUR;
    revise(&mut q, 4.6, now);
    for (wait, status) in RETRY.into_iter().zip([None, Some(500), Some(429), Some(503)]) {
        let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
        dog.edited(&edit, status, now);
        assert!(dog.edits(&[&q], SITE, now + wait - 1).is_empty(), "{status:?}");
        now += wait;
    }
    // Discord allows few edits of a message that is older than an hour, and does not say when the next one is
    for _ in 0..3 {
        let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
        dog.edited(&edit, Some(429), now);
        assert!(dog.edits(&[&q], SITE, now + HOUR - 1).is_empty());
        now += HOUR;
    }
    let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
    dog.edited(&edit, Some(200), now);
    assert!(dog.edits(&[&q], SITE, now + HOUR).is_empty(), "said");
    revise(&mut q, 4.7, now + HOUR);
    now += HOUR;
    let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
    dog.edited(&edit, None, now);
    now += RETRY[0];
    let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
    dog.edited(&edit, Some(404), now);
    revise(&mut q, 4.8, now + MINUTE);
    now += 2 * MINUTE;
    assert!(!dog.follows(now) && dog.edits(&[&q], SITE, now).is_empty());
    assert!(!dog.look([&q], silent, now), "and nothing takes its place");
}

#[test]
fn an_edit_is_tried_for_as_long_as_the_message_is_followed() {
    let mut q = quake("bmg2026aaaa", Some(5.0));
    let mut dog = posted(&q);
    revise(&mut q, 4.6, NOW + HOUR);
    let mut tries = Vec::new();
    for now in (0..3 * DAY).step_by(10_000).map(|after| NOW + HOUR + after) {
        dog.look([&q], silent, now);
        for edit in dog.edits(&[&q], SITE, now) {
            dog.edited(&edit, Some(429), now);
            tries.push(now);
        }
    }
    assert_eq!(tries.len(), 51);
    let last = tries.pop().unwrap() - q.time;
    assert!(last <= EDIT_FOR && last > EDIT_FOR - HOUR, "{last}");
    assert!(dog.told.is_empty(), "nothing of it stays");
}

#[test]
fn what_the_owner_changes_before_an_edit() {
    let mut q = quake("bmg2026aaaa", Some(5.0));
    let old = posted(&q);
    let now = NOW + HOUR;
    let put = |change: &dyn Fn(&mut Value)| {
        let mut dog: Watchdog = serde_json::from_value(serde_json::to_value(&old).unwrap()).unwrap();
        dog.put("watch001", wanted(change), &[sample()], NOW + MINUTE)
            .unwrap();
        dog
    };
    let message = |edit: &Edit| written(&edit.hook, &data(None, &edit.quake, &edit.name, SITE, "")).0;
    // a new text is for the next message, and for this one when BMKG changes it
    let new = |w: &mut Value| {
        (w["name"], w["hooks"][0]["template"]) = ("Office".into(), "[\"{{ alert }} {{ mag }}\"]".into())
    };
    assert!(put(&new).edits(&[&q], SITE, now).is_empty());
    revise(&mut q, 4.6, now);
    let edits = put(&new).edits(&[&q], SITE, now);
    assert_eq!(
        edits.iter().map(message).collect::<Vec<_>>(),
        ["[\"Office 4.6\"]"]
    );
    // off is silent, and on again goes on
    let mut dog = put(&|w| w["on"] = false.into());
    assert!(dog.edits(&[&q], SITE, now).is_empty());
    dog.put("watch001", wanted(|_| ()), &[sample()], now).unwrap();
    assert_eq!(dog.edits(&[&q], SITE, now).len(), 1);
    // the message is not where the alert goes now
    let elsewhere = |w: &mut Value| w["hooks"][0]["address"] = "https://hooks.example/other".into();
    assert!(!put(&elsewhere).follows(now));
    assert!(!put(&|w| w["hooks"][0]["id"] = "hook0002".into()).follows(now));
    // moved while the message is on its way: its id means nothing there
    let mut dog = self::dog();
    let first = quake("bmg2026aaaa", Some(5.0));
    assert!(dog.look([&first], silent, NOW));
    let task = dog.due(NOW).pop().unwrap();
    let went = dog.get("watch001").unwrap().hooks[0].address.clone();
    dog.put("watch001", wanted(elsewhere), &[sample()], NOW).unwrap();
    dog.posted(&task, &went, "77".into(), 0, NOW, NOW);
    assert!(!dog.follows(NOW));
    // gone while the edit is on its way
    let mut dog = put(&|_| ());
    let edit = dog.edits(&[&q], SITE, now).pop().unwrap();
    dog.remove("watch001");
    dog.edited(&edit, Some(200), now);
    assert!(!dog.follows(now) && dog.edits(&[&q], SITE, now).is_empty());
}

#[test]
fn news_of_a_tsunami_is_never_an_edit() {
    let mut q = quake("bmg2026aaaa", Some(7.0));
    let mut dog = posted(&q);
    let now = NOW + HOUR;
    revise(&mut q, 7.4, now);
    let calm = q.clone();
    q.tsunami = tsunami_of("h", false);
    assert!(dog.look([&q], silent, now));
    assert_eq!(events(&dog), [Event::Tsunami]);
    assert!(dog.edits(&[&q], SITE, now).is_empty());
    // BMKG moves the warning to another quake
    assert_eq!(dog.edits(&[&calm], SITE, now).len(), 1);
}

#[test]
fn of_a_quake_that_is_listed_twice_the_newer_entry_counts() {
    let mut old = quake("bmg2026aaaa", Some(5.0));
    old.wib_ids = vec!["20261222163016".into()];
    let mut dog = posted(&old);
    let mut new = old.clone();
    new.id = "bmg2026bbbb".into();
    revise(&mut new, 4.6, NOW + MINUTE);
    for list in [[&old, &new], [&new, &old]] {
        assert_eq!(dog.edits(&list, SITE, NOW + MINUTE)[0].quake.mag, Some(4.6));
    }
    // BMKG's alert has gone from the old entry to the new one: both change in that moment
    (old.wib_ids, old.updated_at) = (Vec::new(), new.updated_at);
    for list in [[&old, &new], [&new, &old]] {
        assert_eq!(dog.edits(&list, SITE, NOW + MINUTE)[0].quake.mag, Some(4.6));
    }
    revise(&mut old, 4.8, NOW + 2 * MINUTE);
    for list in [[&old, &new], [&new, &old]] {
        assert_eq!(dog.edits(&list, SITE, NOW + 2 * MINUTE)[0].quake.mag, Some(4.8));
    }
}

/// A small quake, and seconds later the great one beside it.
#[test]
fn two_that_were_told_apart_keep_their_own_messages() {
    let (mut small, mut great) = (quake("bmg2026aaaa", Some(4.5)), quake("bmg2026bbbb", Some(6.0)));
    great.time += 5 * SECOND;
    let mut dog = dog();
    assert!(dog.look([&small], silent, NOW));
    assert!(dog.look([&great, &small], silent, NOW));
    post(&mut dog, &[&great, &small], NOW);
    let mut edited = |great: &Quake, small: &Quake, now| {
        assert!(!dog.look([great, small], silent, now));
        let edits = dog.edits(&[great, small], SITE, now);
        edits.iter().for_each(|edit| dog.edited(edit, Some(200), now));
        let edits = edits.into_iter().map(|edit| (edit.id, edit.quake.mag));
        edits.collect::<Vec<_>>()
    };
    revise(&mut small, 4.7, NOW + HOUR);
    let first = edited(&great, &small, NOW + HOUR);
    assert_eq!(first, [("at bmg2026aaaa".into(), Some(4.7))]);
    // now they are as strong as one quake that is listed twice
    revise(&mut great, 5.2, NOW + 2 * HOUR);
    let second = edited(&great, &small, NOW + 2 * HOUR);
    assert_eq!(second, [("at bmg2026bbbb".into(), Some(5.2))]);
}

#[test]
fn few_messages_are_edited_at_a_time_and_only_the_last_ones_are_followed() {
    let mut quakes: Vec<Quake> = (0..MAX_POSTS + 5)
        .map(|i| quake(&format!("bmg2026a{i:03}"), Some(5.0)))
        .collect();
    (0..)
        .zip(&mut quakes)
        .for_each(|(i, q)| q.time -= i * 15 * SECOND);
    let mut dog = dog();
    dog.look(&quakes, silent, NOW);
    while dog.has_due(NOW) {
        post(&mut dog, &quakes.iter().collect::<Vec<_>>(), NOW);
    }
    let followed = |dog: &Watchdog| dog.told.iter().filter(|t| !t.posts.is_empty()).count();
    assert_eq!((dog.told.len(), followed(&dog)), (MAX_POSTS + 5, MAX_POSTS));
    assert!(serde_json::to_string(&dog).unwrap().len() < 40_000);
    let now = NOW + MINUTE;
    for q in &mut quakes {
        revise(q, 4.6, now);
    }
    let list: Vec<&Quake> = quakes.iter().collect();
    let mut edited = Vec::new();
    loop {
        let edits = dog.edits(&list, SITE, now);
        if edits.is_empty() {
            break;
        }
        assert_eq!(edits.len(), EDITS);
        for edit in &edits {
            dog.edited(edit, Some(200), now);
            edited.push(edit.id.clone());
        }
    }
    let newest_first = (5..MAX_POSTS + 5).rev().map(|i| format!("at bmg2026a{i:03}"));
    assert_eq!(edited, newest_first.collect::<Vec<_>>());
}
