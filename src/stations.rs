//! BMKG's stations, put together from BMKG's station file, its reviewed lists of single quakes and ISC's registry. None
//! of them has all stations, and each has some in the wrong place, so for every station the newest word counts. Then
//! no table of corrections is needed: a place is right again as soon as one of them has it right.
//! Pure state, like the catalogue: lists go in, one list comes out.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::feeds::{Bad, long_enough};
use crate::model::Station;
use crate::parse::words;
use crate::time::Ms;
use crate::towns::{Nearby, km};

/// What one source says about a station.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Empty when the source has none.
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Since when it says so.
    pub since: Ms,
}

/// By the station's code.
pub type Entries = BTreeMap<String, Entry>;

/// An entry of BMKG's file that moved less than this says the same as before.
const MOVED_KM: f64 = 1.0;
/// Two sources mean the same station when their places are this close, or when their names share a word this long.
/// A code alone is not enough: SKSI is in Aceh at BMKG, and on Sulawesi in the registry.
const SAME_KM: f64 = 100.0;
const SAME_WORD: usize = 5;

#[derive(Default, Serialize, Deserialize)]
pub struct Stations {
    /// Upload time of the first version of BMKG's file that was read. What was in it is as old as that, however often
    /// BMKG uploads the file again.
    first: Ms,
    file: Entries,
    /// What was in an earlier version of it. One that comes back to the same place is no news.
    #[serde(default)]
    gone: Entries,
    /// BMKG's network in ISC's registry. `since` is when the station opened.
    registry: Entries,
}

impl Stations {
    /// BMKG's file, uploaded `at`. Only what is new or has moved is news.
    pub fn renew_file(&mut self, list: Vec<Station>, at: Ms) -> Result<(), Bad> {
        long_enough(list.len(), self.file.len())?;
        if self.file.is_empty() {
            self.first = at;
        }
        let mut known = std::mem::take(&mut self.gone);
        known.append(&mut self.file);
        let entry = |s: Station| {
            let place = (s.lat, s.lon);
            let stays = |old: &&Entry| km((old.lat, old.lon), place) <= MOVED_KM;
            let since = known.get(&s.code).filter(stays).map_or(at, |old| old.since);
            let (name, lat, lon) = (s.name, s.lat, s.lon);
            (
                s.code,
                Entry {
                    name,
                    lat,
                    lon,
                    since,
                },
            )
        };
        self.file = list.into_iter().map(entry).collect();
        known.retain(|code, _| !self.file.contains_key(code));
        self.gone = known;
        Ok(())
    }

    pub fn renew_registry(&mut self, registry: Entries) -> Result<(), Bad> {
        long_enough(registry.len(), self.registry.len())?;
        self.registry = registry;
        Ok(())
    }

    /// All stations by code. `listed` is what BMKG's newest reviewed list with each station says. None before BMKG's
    /// file is here.
    pub fn all(&self, listed: &Entries) -> Option<Vec<Station>> {
        if self.file.is_empty() {
            return None;
        }
        let towns = Nearby::new();
        let codes: BTreeSet<&String> = [&self.file, listed, &self.registry]
            .into_iter()
            .flat_map(BTreeMap::keys)
            .collect();
        let stations = codes.into_iter();
        Some(
            stations
                .filter_map(|code| self.station(code, listed.get(code), &towns))
                .collect(),
        )
    }

    fn station(&self, code: &str, listed: Option<&Entry>, towns: &Nearby) -> Option<Station> {
        let filed = self.file.get(code);
        let registered = self.registry.get(code).filter(|r| match listed.or(filed) {
            Some(known) => same(known, r) || filed.is_some_and(|f| same(f, r)),
            // one that was there before BMKG's file, and is not in it, is no station of BMKG's
            None => r.since > self.first,
        });
        let news = filed.filter(|f| f.since > self.first && listed.is_none_or(|l| f.since > l.since));
        let place = news.or(listed).or(registered).or(filed)?;
        let mut names = [filed, listed, registered].into_iter().flatten().map(|e| &e.name);
        let name = names.find(|name| !name.is_empty()).map_or(code, String::as_str);
        // one word of BMKG, and nobody else to ask
        let alone = !self.registry.is_empty() && registered.is_none() && filed.is_some() != listed.is_some();
        Some(Station {
            code: code.to_string(),
            name: name.to_string(),
            lat: place.lat,
            lon: place.lon,
            doubtful: alone && towns.far(name, (place.lat, place.lon)),
        })
    }
}

fn same(a: &Entry, b: &Entry) -> bool {
    let long = |e: &Entry| -> BTreeSet<String> {
        let words = words(&e.name).into_iter();
        words.filter(|w| w.len() >= SAME_WORD && w != "station").collect()
    };
    km((a.lat, a.lon), (b.lat, b.lon)) <= SAME_KM || !long(a).is_disjoint(&long(b))
}

#[cfg(test)]
mod tests;
