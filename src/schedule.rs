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
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Poller {
    feeds: BTreeMap<Feed, FeedState>,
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

    /// BMKG gave a good answer. The newest-quake file alone decides the status: it is what the page is about.
    pub fn answered(&mut self, feed: Feed, now: Ms) {
        if feed == Feed::NewestQuake {
            self.last_ok = Some(now);
        }
    }

    pub fn status(&self, now: Ms) -> SourceStatus {
        let state = match self.last_ok.map(|at| now - at) {
            Some(age) if age <= LATE_AFTER => SourceState::Ok,
            Some(age) if age <= DOWN_AFTER => SourceState::Late,
            _ => SourceState::Down,
        };
        SourceStatus {
            state,
            last_ok_at: self.last_ok,
        }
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
        p.answered(Feed::Week, T0);
        assert_eq!(
            p.status(T0).state,
            SourceState::Down,
            "only the newest-quake file counts"
        );
        p.answered(Feed::NewestQuake, T0);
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
        assert_eq!(p.status(T0 + DAY).last_ok_at, Some(T0));
    }
}
