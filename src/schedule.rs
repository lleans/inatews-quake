//! What to ask BMKG for, how often, and what that says about the source. And when to ask the other services for their
//! lists of stations. No I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{Lists, SourceState, SourceStatus};
use crate::time::{DAY, MINUTE, Ms, SECOND};

/// How often the poller runs while a page is connected, and while none is.
pub const ACTIVE_EVERY: Ms = 5 * SECOND;
/// No page is connected, but the owner's alerts wait for news.
pub const WATCH_EVERY: Ms = 10 * SECOND;
pub const IDLE_EVERY: Ms = 20 * SECOND;

/// How often at the most a file is asked for that never came.
const MISSING_EVERY: Ms = 10 * MINUTE;

const LATE_AFTER: Ms = 30 * SECOND;
const DOWN_AFTER: Ms = 2 * MINUTE;

/// Who is waiting for news.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Active,
    Watch,
    Idle,
}

impl Pace {
    pub fn every(self) -> Ms {
        match self {
            Self::Active => ACTIVE_EVERY,
            Self::Watch => WATCH_EVERY,
            Self::Idle => IDLE_EVERY,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Feed {
    NewestQuake,
    NewestAlert,
    Week,
    Tsunami,
    Strong,
    Felt,
    Quarter,
    Stations,
    Catalogue,
}

impl Feed {
    pub const ALL: [Self; 9] = [
        Self::NewestQuake,
        Self::NewestAlert,
        Self::Week,
        Self::Tsunami,
        Self::Strong,
        Self::Felt,
        Self::Quarter,
        Self::Stations,
        Self::Catalogue,
    ];

    pub fn file(self) -> &'static str {
        match self {
            Self::NewestQuake => "lastQL.json",
            Self::NewestAlert => "datagempa.json",
            Self::Week => "gempaQL.json",
            Self::Tsunami => "last30tsunamievent.xml",
            Self::Strong => "last30event.xml",
            Self::Felt => "last30feltevent.xml",
            Self::Quarter => "3mgempaQL.json",
            Self::Stations => "sensor_seismic.json",
            Self::Catalogue => "katalog_gempa.json",
        }
    }

    /// Unchanged files answer 304 with no body, so asking often is cheap for BMKG and for us.
    fn every(self, pace: Pace) -> Ms {
        let (active, watch, idle) = match self {
            Self::NewestQuake | Self::NewestAlert => (ACTIVE_EVERY, WATCH_EVERY, IDLE_EVERY),
            Self::Week => (15 * SECOND, 30 * SECOND, MINUTE),
            Self::Tsunami | Self::Strong | Self::Felt => (30 * SECOND, MINUTE, 2 * MINUTE),
            Self::Quarter => (10 * MINUTE, 10 * MINUTE, 10 * MINUTE),
            Self::Stations | Self::Catalogue => (DAY, DAY, DAY),
        };
        match pace {
            Pace::Active => active,
            Pace::Watch => watch,
            Pace::Idle => idle,
        }
    }

    pub fn timeout(self) -> Ms {
        match self {
            Self::NewestQuake | Self::NewestAlert => 4 * SECOND,
            _ => 15 * SECOND,
        }
    }
}

/// The other services that have lists of stations. What they answer says nothing about BMKG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum List {
    /// ISC's registry, for the places of BMKG's stations.
    Registry,
    /// EarthScope's: which seismographs there are, and which had data lately.
    Seismographs,
    /// EarthScope's: which of them send data now.
    Streams,
    /// IOC's tide gauges.
    Gauges,
}

/// A stand-in's day is short, so that a test sees many.
pub const LIST_DAY: Ms = if option_env!("LISTS_BASE").is_some() {
    10 * SECOND
} else {
    DAY
};
const LIST_HOUR: Ms = LIST_DAY / 24;

impl List {
    /// In the order of the first start. The streams are of use only once the seismographs are there.
    pub const ALL: [Self; 4] = [Self::Registry, Self::Seismographs, Self::Streams, Self::Gauges];

    fn every(self) -> Ms {
        match self {
            Self::Streams => LIST_DAY,
            _ => 7 * LIST_DAY,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ListState {
    next: Ms,
    /// The last good answer, also one that says "unchanged".
    ok_at: Option<Ms>,
    etag: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FeedState {
    pub etag: Option<String>,
    /// Upload time of the newest version used.
    pub version: i64,
    asked_at: Ms,
    /// The last good answer, also one that says "unchanged".
    ok_at: Option<Ms>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Poller {
    feeds: BTreeMap<Feed, FeedState>,
    /// Stands for `ok_at` in what was stored before there was one, so that the update does not look like an outage.
    /// It is not renewed: a file that cannot be read from then on is late, and then down.
    last_ok: Option<Ms>,
    /// When to look for BMKG's reviewed lists again. 0: now.
    #[serde(default)]
    pub lists_at: Ms,
    #[serde(default, deserialize_with = "known_lists")]
    others: BTreeMap<List, ListState>,
}

/// A list stored under a name that is gone (`Terrain`) is dropped; the others stay, as their turns and ages are kept.
fn known_lists<'de, D: Deserializer<'de>>(de: D) -> Result<BTreeMap<List, ListState>, D::Error> {
    let stored = BTreeMap::<String, ListState>::deserialize(de)?;
    Ok(stored
        .into_iter()
        .filter_map(|(name, state)| {
            let list = serde_json::from_value::<List>(serde_json::Value::String(name)).ok()?;
            Some((list, state))
        })
        .collect())
}

impl Poller {
    /// Feeds to ask now, and marks them asked. Alarms jitter, so half a second early counts as due.
    pub fn take_due(&mut self, now: Ms, pace: Pace) -> Vec<(Feed, Option<String>)> {
        Feed::ALL
            .into_iter()
            .filter_map(|feed| {
                let state = self.feeds.entry(feed).or_default();
                let every = match state.ok_at {
                    Some(_) => feed.every(pace),
                    None => feed.every(pace).min(MISSING_EVERY),
                };
                if now - state.asked_at < every - SECOND / 2 {
                    return None;
                }
                state.asked_at = now;
                Some((feed, state.etag.clone()))
            })
            .collect()
    }

    pub fn version(&self, feed: Feed) -> i64 {
        self.feeds.get(&feed).map_or(0, |s| s.version)
    }

    /// A version was read and used. Until then the old etag stays, so a bad file is asked for again.
    pub fn used(&mut self, feed: Feed, etag: Option<String>, version: i64) {
        let state = self.feeds.entry(feed).or_default();
        state.etag = etag;
        state.version = version;
    }

    /// What was made of a file is not there. If the file was used before, asks for all of it at the next poll, whether
    /// it changed or not.
    pub fn forget(&mut self, feed: Feed) {
        if self.version(feed) > 0 {
            self.feeds.remove(&feed);
        }
    }

    /// The same for all of BMKG's files.
    pub fn forget_all(&mut self) {
        let others = std::mem::take(&mut self.others);
        *self = Self {
            others,
            ..Self::default()
        };
    }

    /// BMKG gave a good answer.
    pub fn answered(&mut self, feed: Feed, now: Ms) {
        self.feeds.entry(feed).or_default().ok_at = Some(now);
    }

    /// The list to ask for now, if any, with its etag: the one that has waited longest. Books its next turn, which holds
    /// if nothing comes of this one: in a day, or in an hour as long as there is no list at all.
    pub fn take_list(&mut self, now: Ms) -> Option<(List, Option<String>)> {
        let next = |list: &List| self.others.get(list).map_or(0, |state| state.next);
        let list = List::ALL
            .into_iter()
            .min_by_key(next)
            .filter(|list| next(list) <= now)?;
        let state = self.others.entry(list).or_default();
        let is_there = state.ok_at.is_some();
        state.next = now + if is_there { LIST_DAY } else { LIST_HOUR };
        Some((list, state.etag.clone()))
    }

    /// A good answer: the list was used, or has not changed. Its next turn is at `next`, or at the usual time.
    pub fn listed(&mut self, list: List, etag: Option<String>, next: Option<Ms>, now: Ms) {
        let next = next.map_or(now + list.every(), |at| at.max(now));
        let ok_at = Some(now);
        self.others.insert(list, ListState { next, ok_at, etag });
    }

    /// What was made of a list is not there. If it was asked for before, asks for all of it within the hour, but not
    /// at once: this can happen each time the object wakes.
    pub fn forget_list(&mut self, list: List, now: Ms) {
        if let Some(state) = self.others.get_mut(&list) {
            *state = ListState {
                next: state.next.min(now + LIST_HOUR),
                ..ListState::default()
            };
        }
    }

    pub fn lists(&self) -> Lists {
        let of = |list| self.others.get(&list).and_then(|state| state.ok_at);
        Lists {
            stations: self.feeds.get(&Feed::Stations).and_then(|s| s.ok_at),
            registry: of(List::Registry),
            seismographs: of(List::Seismographs),
            streams: of(List::Streams),
            gauges: of(List::Gauges),
        }
    }

    /// Goes by the newest quake and the newest alert, whichever was read longer ago: without the first a page misses
    /// quakes, without the second it cannot say that there is no tsunami warning.
    pub fn status(&self, now: Ms) -> SourceStatus {
        let ok_at = |feed| self.feeds.get(&feed).and_then(|s| s.ok_at).or(self.last_ok);
        // never is the oldest of all
        let last_ok_at = ok_at(Feed::NewestQuake).min(ok_at(Feed::NewestAlert));
        let state = match last_ok_at.map(|at| now - at) {
            Some(age) if age <= LATE_AFTER => SourceState::Ok,
            Some(age) if age <= DOWN_AFTER => SourceState::Late,
            _ => SourceState::Down,
        };
        SourceStatus { state, last_ok_at }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Ms = 1_798_000_000_000;

    fn asked(poller: &mut Poller, seconds: i64, pace: Pace) -> usize {
        poller.take_due(T0 + seconds * SECOND, pace).len()
    }

    #[test]
    fn small_files_often_large_files_seldom() {
        let mut p = Poller::default();
        assert_eq!(
            asked(&mut p, 0, Pace::Active),
            9,
            "the first poll asks for everything"
        );
        assert_eq!(
            [5, 10, 15, 20, 25, 30].map(|s| asked(&mut p, s, Pace::Active)),
            [2, 2, 3, 2, 2, 6]
        );
        assert_eq!(asked(&mut p, 32, Pace::Active), 0);
        assert_eq!(
            [50, 70, 90, 110].map(|s| asked(&mut p, s, Pace::Idle)),
            [2, 2, 3, 2]
        );
        assert_eq!(
            [120, 130, 140, 150].map(|s| asked(&mut p, s, Pace::Watch)),
            [6, 2, 2, 3]
        );
    }

    #[test]
    fn requests_per_minute_stay_modest() {
        let mut p = Poller::default();
        asked(&mut p, 0, Pace::Active);
        let total: usize = (1..=12).map(|i| asked(&mut p, i * 5, Pace::Active)).sum();
        assert_eq!(total, 12 * 2 + 4 + 2 * 3);
    }

    #[test]
    fn a_bad_file_keeps_the_old_etag() {
        let mut p = Poller::default();
        p.used(Feed::Week, Some("a".into()), 7);
        let due = p.take_due(T0, Pace::Active);
        assert!(due.contains(&(Feed::Week, Some("a".into()))));
        assert_eq!(p.version(Feed::Week), 7);
    }

    #[test]
    fn status_by_age_of_the_last_good_answer() {
        let mut p = Poller::default();
        assert_eq!(p.status(T0).state, SourceState::Down);
        for feed in Feed::ALL {
            if feed != Feed::NewestAlert {
                p.answered(feed, T0 + 5 * SECOND);
            }
        }
        assert_eq!(
            p.status(T0 + 5 * SECOND).state,
            SourceState::Down,
            "whether there is a warning is not known"
        );
        p.answered(Feed::NewestAlert, T0);
        let at = |s: i64| p.status(T0 + s * SECOND).state;
        assert_eq!(
            [at(0), at(30), at(31), at(120), at(121)],
            [
                SourceState::Ok,
                SourceState::Ok,
                SourceState::Late,
                SourceState::Late,
                SourceState::Down
            ]
        );
        assert_eq!(p.status(T0 + DAY).last_ok_at, Some(T0), "the older of the two");
        p.answered(Feed::NewestAlert, T0 + DAY);
        assert_eq!(p.status(T0 + DAY).last_ok_at, Some(T0 + 5 * SECOND));
    }

    #[test]
    fn normal_answers_never_look_late() {
        use Feed::{NewestAlert, NewestQuake};
        for pace in [Pace::Active, Pace::Watch, Pace::Idle] {
            let mut p = Poller::default();
            let mut asked = T0;
            for round in 0..60 {
                assert!(p.take_due(asked, pace).len() >= 2);
                // one comes at once and the other just before it would be given up, now this, now that
                let (soon, late) = (asked + SECOND / 10, asked + NewestAlert.timeout());
                let (first, second) = if round % 2 == 0 {
                    (NewestQuake, NewestAlert)
                } else {
                    (NewestAlert, NewestQuake)
                };
                p.answered(first, soon);
                let before = p.status(late).state;
                assert!(round == 0 || before == SourceState::Ok, "{pace:?}, round {round}");
                p.answered(second, late);
                assert_eq!(p.status(late).state, SourceState::Ok);
                // an alarm can come a little late
                asked += pace.every() + round % 3 * SECOND;
            }
        }
    }

    #[test]
    fn a_state_from_before_alerts_counted_holds_for_a_moment() {
        let mut p: Poller = serde_json::from_value(serde_json::json!({
            "feeds": { "NewestQuake": { "etag": null, "version": 1, "asked_at": T0 },
                "NewestAlert": { "etag": null, "version": 1, "asked_at": T0 } },
            "last_ok": T0,
        }))
        .unwrap();
        // from here on only the quakes can be read
        let mut state = |s: i64| {
            p.answered(Feed::NewestQuake, T0 + s * SECOND);
            p.status(T0 + s * SECOND).state
        };
        assert_eq!(
            [state(5), state(30), state(35), state(120), state(125)],
            [
                SourceState::Ok,
                SourceState::Ok,
                SourceState::Late,
                SourceState::Late,
                SourceState::Down
            ]
        );
        p.answered(Feed::NewestAlert, T0 + 125 * SECOND);
        assert_eq!(p.status(T0 + 125 * SECOND).state, SourceState::Ok);
    }

    #[test]
    fn a_file_that_never_came_is_asked_for_sooner() {
        let mut p = Poller::default();
        let mut stations = |minute: i64, came: bool| {
            let due = p.take_due(T0 + minute * MINUTE, Pace::Idle);
            let asked = due.iter().any(|(feed, _)| *feed == Feed::Stations);
            if asked && came {
                p.answered(Feed::Stations, T0 + minute * MINUTE);
            }
            asked
        };
        assert_eq!(
            [0, 9, 10, 19].map(|m| stations(m, false)),
            [true, false, true, false]
        );
        assert!(stations(20, true));
        assert_eq!(
            [30, 24 * 60, 24 * 60 + 20].map(|m| stations(m, false)),
            [false, false, true]
        );
        assert!(
            !stations(24 * 60 + 30, false),
            "what is there is good for another day"
        );
    }

    #[test]
    fn a_file_is_forgotten_once() {
        let mut p = Poller::default();
        let asked = |p: &mut Poller, seconds: i64| {
            let due = p.take_due(T0 + seconds * SECOND, Pace::Idle);
            due.into_iter().find(|(feed, _)| *feed == Feed::Stations)
        };
        asked(&mut p, 0);
        p.answered(Feed::Stations, T0);
        p.used(Feed::Stations, Some("a".into()), 7);
        p.forget(Feed::Stations);
        assert_eq!(
            asked(&mut p, 20),
            Some((Feed::Stations, None)),
            "at once, and all of it"
        );
        // that failed, and what was made of it is still missing each time the object wakes
        p.forget(Feed::Stations);
        assert_eq!(asked(&mut p, 40), None);
    }

    const HOUR: Ms = DAY / 24;

    fn next(p: &mut Poller, at: Ms) -> Option<List> {
        p.take_list(at).map(|(list, _)| list)
    }

    /// One after the other, and each gives a good answer.
    fn all_listed() -> Poller {
        let mut p = Poller::default();
        for list in List::ALL {
            assert_eq!(next(&mut p, T0), Some(list));
            p.listed(list, Some("a".into()), None, T0);
        }
        assert_eq!(next(&mut p, T0), None);
        p
    }

    #[test]
    fn lists_come_weekly_and_what_sends_now_daily() {
        let mut p = all_listed();
        assert_eq!(next(&mut p, T0 + DAY - 1), None);
        for day in 1..7 {
            assert_eq!(
                p.take_list(T0 + day * DAY),
                Some((List::Streams, Some("a".into())))
            );
            p.listed(List::Streams, Some("a".into()), None, T0 + day * DAY);
            assert_eq!(next(&mut p, T0 + day * DAY), None);
        }
        let week = T0 + 7 * DAY;
        let due: Vec<List> = std::iter::from_fn(|| next(&mut p, week)).collect();
        assert_eq!(due, List::ALL);
    }

    #[test]
    fn a_list_that_failed_is_asked_for_again_after_a_day() {
        let mut p = all_listed();
        let week = T0 + 7 * DAY;
        p.listed(List::Streams, None, None, week);
        assert_eq!(p.take_list(week), Some((List::Registry, Some("a".into()))));
        // nothing comes of it, and the object is made anew
        let mut p: Poller = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        while let Some(list) = next(&mut p, week) {
            p.listed(list, None, None, week);
        }
        assert_eq!(next(&mut p, week + DAY - 1), None);
        assert_eq!(p.take_list(week + DAY), Some((List::Registry, Some("a".into()))));
        assert_eq!(p.lists().registry, Some(T0), "the last good answer");
    }

    #[test]
    fn a_list_that_never_came_is_asked_for_again_after_an_hour() {
        let mut p = Poller::default();
        let due = |p: &mut Poller, at: Ms| std::iter::from_fn(|| next(p, at)).count();
        assert_eq!(due(&mut p, T0), List::ALL.len(), "each once");
        assert_eq!(due(&mut p, T0 + HOUR - 1), 0);
        assert_eq!(due(&mut p, T0 + HOUR), List::ALL.len());
    }

    #[test]
    fn the_list_that_has_waited_longest_goes_first() {
        let mut p = all_listed();
        p.listed(List::Registry, None, None, T0 + HOUR);
        let order: Vec<List> = std::iter::from_fn(|| next(&mut p, T0 + 7 * DAY + HOUR)).collect();
        let expected = [List::Streams, List::Seismographs, List::Gauges, List::Registry];
        assert_eq!(order, expected);
    }

    #[test]
    fn a_lost_list_comes_within_the_hour_and_in_full() {
        let mut p = all_listed();
        // it is missing each time the object wakes
        for minute in [0, 20, 40] {
            p.forget_list(List::Registry, T0 + minute * MINUTE);
            assert_eq!(next(&mut p, T0 + minute * MINUTE), None);
        }
        assert_eq!(p.lists().registry, None);
        assert_eq!(p.take_list(T0 + HOUR), Some((List::Registry, None)));
        // one that was due anyway stays due
        let mut p = Poller::default();
        p.forget_list(List::Registry, T0);
        assert_eq!(next(&mut p, T0), Some(List::Registry));
    }

    #[test]
    fn each_list_tells_its_own_age() {
        let mut p = Poller::default();
        p.answered(Feed::Stations, 1);
        for (list, at) in List::ALL.into_iter().zip(2..) {
            p.listed(list, None, None, at);
        }
        let expected = Lists {
            stations: Some(1),
            registry: Some(2),
            seismographs: Some(3),
            streams: Some(4),
            gauges: Some(5),
        };
        assert_eq!(p.lists(), expected);
    }

    #[test]
    fn a_list_stored_under_a_gone_name_is_dropped_and_the_others_stay() {
        // what an earlier version stored, with the height of the ground among the lists
        let stored = r#"{"feeds":{},"others":{"Terrain":{"next":5,"ok_at":null,"etag":null},"Gauges":{"next":7,"ok_at":3,"etag":"x"}}}"#;
        let p: Poller = serde_json::from_str(stored).unwrap();
        assert_eq!(p.others.len(), 1);
        assert_eq!(
            p.others.get(&List::Gauges).map(|s| (s.next, s.ok_at)),
            Some((7, Some(3)))
        );
    }

    #[test]
    fn other_services_say_nothing_about_bmkg() {
        let mut p = Poller::default();
        p.answered(Feed::NewestQuake, T0);
        p.answered(Feed::NewestAlert, T0);
        for list in List::ALL {
            assert_eq!(next(&mut p, T0), Some(list)); // and none ever answers
        }
        assert_eq!(p.status(T0 + 30 * SECOND).state, SourceState::Ok);
        for list in List::ALL {
            p.listed(list, None, None, T0 + DAY);
        }
        assert_eq!(
            p.status(T0 + DAY),
            SourceStatus {
                state: SourceState::Down,
                last_ok_at: Some(T0)
            }
        );
        // and when BMKG's catalogue is lost, the others are not asked again
        p.forget_all();
        assert_eq!(p.status(T0 + DAY).last_ok_at, None);
        assert_eq!((next(&mut p, T0 + DAY), p.lists().gauges), (None, Some(T0 + DAY)));
    }

    #[test]
    fn a_state_from_before_there_were_lists_asks_for_all() {
        let mut p: Poller = serde_json::from_str("{\"feeds\":{},\"last_ok\":null,\"lists_at\":5}").unwrap();
        assert_eq!(std::iter::from_fn(|| next(&mut p, T0)).count(), List::ALL.len());
    }
}
