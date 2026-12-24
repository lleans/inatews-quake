//! Small quakes after they leave the live list, one stored text per UTC day. BMKG shows them for 7 days only.
//! Apart from the catalogue, so that keeping them costs the live list nothing: only a request that goes back
//! this far reads them.

use std::collections::HashSet;

use crate::catalog::{Archived, KEEP_ALL, NOTABLE_MAG, fits};
use crate::model::Quake;
use crate::time::{DAY, Ms};

/// A day more than the 30 that pages show, so that the first of them is whole.
pub const KEEP_SMALL: Ms = 31 * DAY;

fn key(day: Ms) -> String {
    format!("day:{day}")
}

/// Sorts quakes that left the catalogue under the stored day they belong to. Too old ones are left out.
pub fn by_day(archived: Vec<Archived>, now: Ms) -> Vec<(String, Vec<Archived>)> {
    let mut days: Vec<(String, Vec<Archived>)> = Vec::new();
    for quake in archived {
        let Some(time) = quake.time().filter(|t| now - t < KEEP_SMALL) else {
            continue;
        };
        let key = key(time.div_euclid(DAY));
        match days.iter_mut().find(|(k, _)| *k == key) {
            Some((_, day)) => day.push(quake),
            None => days.push((key, vec![quake])),
        }
    }
    days
}

/// The stored days a list needs, none when the catalogue has it all.
pub fn needed(since: Ms, min_mag: f64, now: Ms) -> Vec<String> {
    let (from, to) = (since.max(now - KEEP_SMALL), now - KEEP_ALL);
    if min_mag >= NOTABLE_MAG || from >= to {
        return Vec::new();
    }
    (from.div_euclid(DAY)..=to.div_euclid(DAY)).map(key).collect()
}

/// Days that are over, looked back far enough for a service that was off for a month.
pub fn expired(now: Ms) -> Vec<String> {
    let last = (now - KEEP_SMALL).div_euclid(DAY) - 1;
    (last - 30..=last).map(key).collect()
}

/// The stored quakes that belong in a list and are not in it already.
pub fn older(days: &[Archived], listed: &[&Quake], since: Ms, min_mag: f64) -> Vec<Quake> {
    let mut known: HashSet<&str> = listed.iter().map(|q| q.id.as_str()).collect();
    days.iter()
        .filter(|a| a.id().is_some_and(|id| known.insert(id)))
        .filter_map(|a| Some(a.restore()?.0))
        .filter(|q| fits(q, since, min_mag))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{HOUR, parse_utc};

    fn now() -> Ms {
        parse_utc("2026-12-23 09:15:00").unwrap()
    }

    fn small(id: &str, days_ago: i64, mag: f64) -> Archived {
        serde_json::from_value(serde_json::json!({
            "inner": { "id": id, "time": now() - days_ago * DAY, "lat": -8.0, "lon": 120.0, "depth": 10.0,
                       "mag": mag, "place": "Flores Sea", "reviewed": true, "phases": 12 },
            "alerts": [],
            "seen": { "first": now(), "updated": now() }
        }))
        .unwrap()
    }

    #[test]
    fn quakes_are_stored_under_their_day() {
        let days = by_day(
            vec![
                small("a", 9, 2.0),
                small("b", 10, 2.0),
                small("c", 9, 3.0),
                small("d", 40, 2.0),
            ],
            now(),
        );
        let ids: Vec<Vec<_>> = days
            .iter()
            .map(|(_, d)| d.iter().filter_map(Archived::id).collect())
            .collect();
        assert_eq!(ids, [vec!["a", "c"], vec!["b"]]);
    }

    #[test]
    fn only_a_long_list_with_small_quakes_reads_them() {
        assert!(needed(now() - 7 * DAY, 0.0, now()).is_empty());
        assert!(needed(now() - 30 * DAY, 4.5, now()).is_empty());
        let days = needed(now() - 30 * DAY, 0.0, now());
        assert_eq!(days.len(), 23);
        // what is written is read, and what is deleted is never asked for
        let written = by_day(vec![small("a", 9, 2.0), small("b", 30, 2.0)], now());
        assert!(written.iter().all(|(key, _)| days.contains(key)));
        let longest = needed(now() - 90 * DAY, 0.0, now());
        assert!(expired(now()).iter().all(|key| !longest.contains(key)));
        assert!(expired(now() + DAY).contains(&longest[0]));
    }

    #[test]
    fn a_quake_is_listed_once_and_within_the_limits() {
        let stored = [
            small("a", 9, 2.0),
            small("a", 9, 2.0),
            small("b", 10, 1.0),
            small("c", 30, 3.0),
            small("listed", 9, 3.0),
        ];
        let listed = small("listed", 9, 4.6).restore().unwrap().0;
        let got = older(&stored, &[&listed], now() - 20 * DAY - HOUR, 1.5);
        assert_eq!(got.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), ["a"]);
    }
}
