//! What to ask BMKG for, how often, and what that says about the source. No I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{SourceState, SourceStatus};
use crate::time::{DAY, MINUTE, Ms, SECOND};

/// How often the poller runs while a page is connected, and while none is.
pub const ACTIVE_EVERY: Ms = 5 * SECOND;
/// No page is connected, but the owner's alerts wait for news.
pub const WATCH_EVERY: Ms = 10 * SECOND;
pub const IDLE_EVERY: Ms = 20 * SECOND;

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
    /// When to look for station lists again. 0: now.
    #[serde(default)]
    pub lists_at: Ms,
}

impl Poller {
    /// Feeds to ask now, and marks them asked. Alarms jitter, so half a second early counts as due.
    pub fn take_due(&mut self, now: Ms, pace: Pace) -> Vec<(Feed, Option<String>)> {
        Feed::ALL
            .into_iter()
            .filter_map(|feed| {
                let state = self.feeds.entry(feed).or_default();
                if now - state.asked_at < feed.every(pace) - SECOND / 2 {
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

    /// Asks for the whole file at the next poll, whether it changed or not.
    pub fn forget(&mut self, feed: Feed) {
        self.feeds.remove(&feed);
    }

    /// BMKG gave a good answer.
    pub fn answered(&mut self, feed: Feed, now: Ms) {
        self.feeds.entry(feed).or_default().ok_at = Some(now);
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
}
