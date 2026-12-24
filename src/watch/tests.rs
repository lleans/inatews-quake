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
    assert_eq!(told(&|q| q.mag = Some(3.9)), None);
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
    // both were told as quakes before the warning
    let (mut before, mut after) = (old.clone(), new.clone());
    (before.tsunami, after.tsunami) = (None, None);
    (before.wib_ids, after.wib_ids) = (Vec::new(), Vec::new());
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
    let other = quake("bmg2026bbbb", Some(5.0));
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
    assert!(!dog.look([&q], silent, NOW));
    q.mag = Some(4.4);
    assert!(dog.look([&q], silent, NOW));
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
        let why = "Webhook 1: this is not a complete https:// address.";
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
    assert!(refused(&|w| w["hooks"][0]["template"] = "{{ nope }}".into()));
    assert!(refused(&|w| w["hooks"][0]["template"] = "not json".into()));
    assert!(is_id("abcd1234") && !is_id("preview") && !is_id("a/b/c/d/e"));
}

#[test]
fn it_survives_storage() {
    let mut dog = dog();
    dog.look([&quake("bmg2026aaaa", Some(5.0))], silent, NOW);
    assert_eq!(
        serde_json::from_str::<Watchdog>(&serde_json::to_string(&dog).unwrap()).unwrap(),
        dog
    );
}
