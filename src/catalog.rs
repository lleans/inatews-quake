//! Everything known about recent quakes: BMKG's two id systems, joined into the contract's `Quake` list.
//! Pure state: feeds go in, changes come out. The Durable Object stores and broadcasts them.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::feeds::{AlertRecord, Inner};
use crate::model::{Alert, ChangeKind, PlaceLang, Quake, Tsunami};
use crate::parse::distance_km;
use crate::time::{DAY, HOUR, MINUTE, Ms};

/// Two records are the same quake within these limits. BMKG's own pairs are 0 to 7 s and up to 28 km apart;
/// the margin is for early, badly located versions. Not more time than that: a first tsunami warning can come before
/// its quake is in the list, and must not go to a small one that struck minutes before.
const SAME_QUAKE_TIME: Ms = MINUTE;
const SAME_QUAKE_KM: f64 = 150.0;

/// Every quake stays this long: BMKG's own list covers 7 days. After that, small ones go to `month.rs`.
pub const KEEP_ALL: Ms = 8 * DAY;
/// Quakes with an alert, or this strong, stay as long as BMKG's 90-day list.
const KEEP_NOTABLE: Ms = 92 * DAY;
pub const NOTABLE_MAG: f64 = 4.5;
const KEEP_ALERTS: usize = 300;

/// A record must be missing from this many new versions of its list before it counts as withdrawn.
const MISSES_TO_REMOVE: u8 = 2;
/// Records this close to the edge of a list's window may leave it without being withdrawn.
const WINDOW_EDGE: Ms = HOUR;
/// The 7-day list has reviewed quakes only, so a new quake may be missing from it for a while.
const REVIEW_TIME: Ms = 6 * HOUR;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuakeSource {
    /// `lastQL.json`: one quake, soonest.
    Newest,
    /// `gempaQL.json`: every quake of 7 days.
    Week,
    /// `3mgempaQL.json`: M4.5 and up for 90 days, updated a few times a day.
    Quarter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertSource {
    /// `datagempa.json`: one alert, soonest.
    Newest,
    Felt,
    Strong,
    Tsunami,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry<T> {
    record: T,
    /// Version (upload time) of the file this came from. An older file never overwrites a newer one.
    version: i64,
    /// Whether the full list has had this record. Kept for quakes only.
    #[serde(default)]
    listed: bool,
    #[serde(skip)]
    misses: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AlertEntry {
    #[serde(flatten)]
    entry: Entry<AlertRecord>,
    source: AlertSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Seen {
    first: Ms,
    updated: Ms,
    /// As in `Quake`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    revised: bool,
}

#[derive(Debug, PartialEq)]
pub struct Change {
    pub seq: u64,
    pub kind: ChangeKind,
    pub quake: Quake,
    pub changed: Vec<&'static str>,
}

/// What clients must be told after new data.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Nothing,
    Changes(Vec<Change>),
    /// Quakes were withdrawn, or too much changed for single messages: clients refetch the list.
    Refetch,
}

/// A quake leaving memory, kept in storage so that links to it still work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Archived {
    inner: Option<Inner>,
    alerts: Vec<AlertRecord>,
    seen: Seen,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Catalog {
    seq: u64,
    inner: BTreeMap<String, Entry<Inner>>,
    alerts: BTreeMap<String, AlertEntry>,
    seen: BTreeMap<String, Seen>,
    /// No quake of any size is missing since this moment, and the 7-day list was last used at `covered_until`.
    #[serde(default)]
    all_since: Option<Ms>,
    #[serde(default)]
    covered_until: Ms,
    /// The merged list, by quake id. Follows from the fields above.
    #[serde(skip)]
    quakes: BTreeMap<String, Quake>,
    #[serde(skip)]
    by_wib: HashMap<String, String>,
}

/// More changes than this at once are sent as one refetch.
const MAX_CHANGES: usize = 20;

impl Catalog {
    pub fn from_json(json: &str) -> Option<Self> {
        let mut catalog: Self = serde_json::from_str(json).ok()?;
        catalog.rebuild(0);
        Some(catalog)
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn is_empty(&self) -> bool {
        self.quakes.is_empty()
    }

    /// Newest first.
    pub fn list(&self, since: Ms, min_mag: f64) -> Vec<&Quake> {
        let mut out: Vec<&Quake> = self.quakes.values().filter(|q| fits(q, since, min_mag)).collect();
        newest_first(&mut out);
        out
    }

    pub fn all_since(&self) -> Option<Ms> {
        self.all_since
    }

    /// Each 7-day list continues the record, unless the service was off for longer than the list goes back.
    fn cover(&mut self, list: &[Inner], now: Ms) {
        let Some(start) = list.iter().map(|q| q.time).min() else {
            return;
        };
        self.all_since = Some(match self.all_since {
            Some(since) if start <= self.covered_until => since.min(start),
            _ => start,
        });
        self.covered_until = now;
    }

    pub fn alert_ids(&self) -> Vec<String> {
        self.alerts.keys().cloned().collect()
    }

    /// A quake by any of its ids, with its alerts, newest first.
    pub fn find(&self, id: &str) -> Option<(Quake, Vec<Alert>)> {
        let quake = self.quakes.get(self.by_wib.get(id).map_or(id, String::as_str))?;
        let alerts = quake
            .wib_ids
            .iter()
            .filter_map(|wib| Some(self.alerts.get(wib)?.entry.record.alert.clone()))
            .collect();
        Some((quake.clone(), alerts))
    }

    /// The id of the quake that has this alert.
    pub fn id_of(&self, wib_id: &str) -> Option<&String> {
        self.by_wib.get(wib_id)
    }

    /// An update for tsunami news that the quake itself does not show, such as warning zones that came in a later
    /// file than the message. Pages load the tsunami list again when they hear of it.
    pub fn announce_tsunami(&mut self, wib_id: &str, now: Ms) -> Option<Change> {
        let id = self.by_wib.get(wib_id)?;
        let quake = self.quakes.get_mut(id)?;
        quake.updated_at = now;
        self.seen.get_mut(id)?.updated = now;
        self.seq += 1;
        Some(Change {
            seq: self.seq,
            kind: ChangeKind::Update,
            quake: quake.clone(),
            changed: vec!["tsunami"],
        })
    }

    pub fn add_quakes(&mut self, source: QuakeSource, list: Vec<Inner>, version: i64, now: Ms) -> Outcome {
        if source == QuakeSource::Week {
            self.count_missing_quakes(&list, version, now);
            self.cover(&list, now);
        }
        for q in list {
            let age = now - q.time;
            let notable = q.mag.is_some_and(|m| m >= NOTABLE_MAG);
            if age < -10 * MINUTE || age > if notable { KEEP_NOTABLE } else { KEEP_ALL } {
                continue;
            }
            let listed = source == QuakeSource::Week;
            let entry = |record, listed| Entry {
                record,
                version,
                listed,
                misses: 0,
            };
            match self.inner.get_mut(&q.id) {
                // the 90-day list lags behind the others, so within their window it only fills gaps
                Some(old) if version < old.version || (source == QuakeSource::Quarter && age < KEEP_ALL) => {
                    old.listed |= listed;
                    old.misses = 0;
                }
                Some(old) => *old = entry(q, old.listed || listed),
                None => {
                    self.inner.insert(q.id.clone(), entry(q, listed));
                }
            }
        }
        self.settle(now)
    }

    pub fn add_alerts(
        &mut self,
        source: AlertSource,
        list: Vec<AlertRecord>,
        version: i64,
        now: Ms,
    ) -> Outcome {
        if source != AlertSource::Newest {
            self.count_missing_alerts(source, &list, version);
        }
        for record in list {
            let id = record.alert.wib_id.clone();
            let entry = Entry {
                record,
                version,
                listed: false,
                misses: 0,
            };
            match self.alerts.get_mut(&id) {
                Some(old) => {
                    old.entry.misses = 0;
                    if source != AlertSource::Newest {
                        old.source = source;
                    }
                    if version >= old.entry.version {
                        old.entry = entry;
                    }
                }
                None => {
                    self.alerts.insert(id, AlertEntry { entry, source });
                }
            }
        }
        self.settle(now)
    }

    /// Quakes BMKG has withdrawn disappear from its 7-day list. One short or odd file must not delete
    /// anything, so a quake has to be missing from two versions, and a list that lost half is not believed.
    fn count_missing_quakes(&mut self, list: &[Inner], version: i64, now: Ms) {
        let Some(start) = list.iter().map(|q| q.time).min() else {
            return;
        };
        let listed: HashSet<&str> = list.iter().map(|q| q.id.as_str()).collect();
        let expected = |e: &Entry<Inner>| {
            e.record.time > start + WINDOW_EDGE
                && e.version < version
                && (e.listed || e.record.time < now - REVIEW_TIME)
        };
        let known = self.inner.values().filter(|e| expected(e)).count();
        if list.len() * 2 < known {
            return;
        }
        self.inner.retain(|id, e| {
            if expected(e) && !listed.contains(id.as_str()) {
                e.misses += 1;
            }
            e.misses < MISSES_TO_REMOVE
        });
    }

    /// The same for alert lists, whose window is "the last 30".
    fn count_missing_alerts(&mut self, source: AlertSource, list: &[AlertRecord], version: i64) {
        let Some(oldest) = list.iter().map(|a| a.alert.wib_id.as_str()).min() else {
            return;
        };
        let listed: HashSet<&str> = list.iter().map(|a| a.alert.wib_id.as_str()).collect();
        let expected =
            |id: &str, a: &AlertEntry| a.source == source && id > oldest && a.entry.version < version;
        let known = self.alerts.iter().filter(|(id, a)| expected(id, a)).count();
        if list.len() * 2 < known {
            return;
        }
        self.alerts.retain(|id, a| {
            if expected(id, a) && !listed.contains(id.as_str()) {
                a.entry.misses += 1;
            }
            a.entry.misses < MISSES_TO_REMOVE
        });
    }

    /// Rebuilds the list and reports what differs from before.
    fn settle(&mut self, now: Ms) -> Outcome {
        let before = std::mem::take(&mut self.quakes);
        let before_by_wib = std::mem::take(&mut self.by_wib);
        self.rebuild(now);

        let mut changes: Vec<(ChangeKind, String, Vec<&'static str>)> = Vec::new();
        let mut continued: HashSet<&str> = HashSet::new();
        for (id, quake) in &mut self.quakes {
            let previous: Vec<&Quake> = before
                .get(id)
                .into_iter()
                .chain(
                    quake
                        .wib_ids
                        .iter()
                        .filter_map(|wib| before.get(before_by_wib.get(wib)?)),
                )
                .collect();
            continued.extend(previous.iter().map(|q| q.id.as_str()));
            let Some(old) = previous.first() else {
                changes.push((ChangeKind::New, id.clone(), Vec::new()));
                continue;
            };
            quake.first_seen = previous.iter().map(|q| q.first_seen).min().unwrap_or(now);
            quake.updated_at = old.updated_at;
            quake.revised = previous.iter().any(|q| q.revised) || is_revision(old, quake);
            let changed = differences(old, quake);
            if !changed.is_empty() {
                quake.updated_at = now;
                changes.push((ChangeKind::Update, id.clone(), changed));
            }
        }
        let withdrawn = before.keys().any(|id| !continued.contains(id.as_str()));
        self.seen = self
            .quakes
            .iter()
            .map(|(id, q)| {
                (
                    id.clone(),
                    Seen {
                        first: q.first_seen,
                        updated: q.updated_at,
                        revised: q.revised,
                    },
                )
            })
            .collect();

        if withdrawn || changes.len() > MAX_CHANGES {
            self.seq += 1;
            return Outcome::Refetch;
        }
        if changes.is_empty() {
            return Outcome::Nothing;
        }
        let mut out: Vec<Change> = changes
            .into_iter()
            .filter_map(|(kind, id, changed)| {
                Some(Change {
                    seq: 0,
                    kind,
                    quake: self.quakes.get(&id)?.clone(),
                    changed,
                })
            })
            .collect();
        out.sort_by_key(|c| c.quake.time);
        for change in &mut out {
            self.seq += 1;
            change.seq = self.seq;
        }
        Outcome::Changes(out)
    }

    /// Joins alerts to quakes. An alert whose quake is not in BMKG's quake lists becomes a quake of its own.
    fn rebuild(&mut self, now: Ms) {
        let mut joined: BTreeMap<&str, Vec<&AlertRecord>> = BTreeMap::new();
        let mut alone: Vec<Vec<&AlertRecord>> = Vec::new();
        // newest alert first, so every group comes out newest first
        for alert in self.alerts.values().rev().map(|a| &a.entry.record) {
            let closest = self
                .inner
                .values()
                .filter_map(|e| Some((gap(&e.record, alert)?, e.record.id.as_str())))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, id)) = closest {
                joined.entry(id).or_default().push(alert);
            } else if let Some(group) = alone
                .iter_mut()
                .find(|g| g.first().is_some_and(|first| gap(*first, alert).is_some()))
            {
                group.push(alert);
            } else {
                alone.push(vec![alert]);
            }
        }
        let seen = |id: &str| {
            self.seen.get(id).copied().unwrap_or(Seen {
                first: now,
                updated: now,
                revised: false,
            })
        };
        self.quakes = self
            .inner
            .values()
            .filter_map(|e| {
                merge(
                    Some(&e.record),
                    joined.get(e.record.id.as_str()).map_or(&[], Vec::as_slice),
                    &seen,
                )
            })
            .chain(alone.iter().filter_map(|group| merge(None, group, &seen)))
            .map(|q| (q.id.clone(), q))
            .collect();
        self.by_wib = self
            .quakes
            .values()
            .flat_map(|q| q.wib_ids.iter().map(|wib| (wib.clone(), q.id.clone())))
            .collect();
    }

    /// Drops what is too old for the list and returns it for the archive. Clients are not told:
    /// these quakes left their window long ago.
    pub fn prune(&mut self, now: Ms) -> Vec<(Vec<String>, Archived)> {
        // the last tsunami messages stay in BMKG's list for over a year, so they stay here too
        let ordinary = || {
            self.alerts
                .iter()
                .filter(|(_, a)| !is_tsunami(&a.entry.record.alert))
        };
        let excess = ordinary().count().saturating_sub(KEEP_ALERTS);
        let old_alerts: HashSet<&String> = ordinary().take(excess).map(|(id, _)| id).collect();
        let expired: Vec<&Quake> = self
            .quakes
            .values()
            .filter(|q| {
                if q.tsunami.is_some() {
                    return false;
                }
                let age = now - q.time;
                let notable = !q.wib_ids.is_empty() || q.mag.is_some_and(|m| m >= NOTABLE_MAG);
                match q.bmg_id {
                    Some(_) => age > if notable { KEEP_NOTABLE } else { KEEP_ALL },
                    None => q.wib_ids.iter().all(|wib| old_alerts.contains(wib)),
                }
            })
            .collect();
        let out: Vec<(Vec<String>, Archived)> = expired
            .into_iter()
            .map(|q| {
                let archived = Archived {
                    inner: self.inner.get(&q.id).map(|e| e.record.clone()),
                    alerts: q
                        .wib_ids
                        .iter()
                        .filter_map(|w| Some(self.alerts.get(w)?.entry.record.clone()))
                        .collect(),
                    seen: Seen {
                        first: q.first_seen,
                        updated: q.updated_at,
                        revised: q.revised,
                    },
                };
                let mut ids = q.wib_ids.clone();
                ids.extend(q.bmg_id.clone());
                (ids, archived)
            })
            .collect();
        for (ids, _) in &out {
            for id in ids {
                self.inner.remove(id);
                self.alerts.remove(id);
                self.seen.remove(id);
            }
        }
        if !out.is_empty() {
            self.rebuild(now);
        }
        out
    }
}

impl Archived {
    pub fn id(&self) -> Option<&str> {
        self.inner.as_ref().map(|q| q.id.as_str())
    }

    pub fn time(&self) -> Option<Ms> {
        self.inner.as_ref().map(|q| q.time)
    }

    /// The same answer `Catalog::find` gave before the quake was archived.
    pub fn restore(&self) -> Option<(Quake, Vec<Alert>)> {
        let alerts: Vec<&AlertRecord> = self.alerts.iter().collect();
        let quake = merge(self.inner.as_ref(), &alerts, &|_| self.seen)?;
        Some((quake, alerts.into_iter().map(|a| a.alert.clone()).collect()))
    }
}

pub fn fits(quake: &Quake, since: Ms, min_mag: f64) -> bool {
    quake.time >= since && (min_mag <= 0.0 || quake.mag.is_some_and(|m| m >= min_mag))
}

pub fn newest_first(list: &mut [&Quake]) {
    list.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| b.id.cmp(&a.id)));
}

/// Where and when, for joining.
pub trait Placed {
    fn at(&self) -> (Ms, f64, f64);
}

impl Placed for (Ms, f64, f64) {
    fn at(&self) -> (Ms, f64, f64) {
        *self
    }
}

impl Placed for Inner {
    fn at(&self) -> (Ms, f64, f64) {
        (self.time, self.lat, self.lon)
    }
}

impl Placed for Quake {
    fn at(&self) -> (Ms, f64, f64) {
        (self.time, self.lat, self.lon)
    }
}

impl Placed for AlertRecord {
    fn at(&self) -> (Ms, f64, f64) {
        (self.time, self.lat, self.lon)
    }
}

/// How badly two records match (seconds plus km / 20), or None when they are different quakes.
pub fn gap(a: &impl Placed, b: &impl Placed) -> Option<f64> {
    gap_within(a, b, SAME_QUAKE_TIME, SAME_QUAKE_KM)
}

/// The same with other limits.
pub fn gap_within(a: &impl Placed, b: &impl Placed, max_time: Ms, max_km: f64) -> Option<f64> {
    let ((t1, lat1, lon1), (t2, lat2, lon2)) = (a.at(), b.at());
    let dt = (t1 - t2).abs();
    if dt > max_time {
        return None;
    }
    let km = distance_km(lat1, lon1, lat2, lon2);
    (km <= max_km).then_some(dt as f64 / 1000.0 + km / 20.0)
}

/// One `Quake` from BMKG's quake record, its alerts (newest first), or both.
fn merge(inner: Option<&Inner>, alerts: &[&AlertRecord], seen: &impl Fn(&str) -> Seen) -> Option<Quake> {
    let newest = alerts.first();
    let (time, lat, lon) = match (inner, newest) {
        (Some(q), _) => q.at(),
        (None, Some(a)) => a.at(),
        (None, None) => return None,
    };
    let id = inner.map(|q| &q.id).or(newest.map(|a| &a.alert.wib_id))?.clone();
    let named = inner.map(|q| q.place.as_str()).filter(|p| !p.is_empty());
    let Seen {
        first,
        updated,
        revised,
    } = seen(&id);
    Some(Quake {
        bmg_id: inner.map(|q| q.id.clone()),
        wib_ids: alerts.iter().map(|a| a.alert.wib_id.clone()).collect(),
        time,
        lat,
        lon,
        depth: inner.map_or_else(|| newest?.depth, |q| q.depth),
        mag: inner.map_or_else(|| newest?.mag, |q| q.mag),
        place: named
            .or(newest.map(|a| a.alert.area.as_str()))
            .unwrap_or_default()
            .to_string(),
        place_lang: if inner.is_some() && (named.is_some() || newest.is_none()) {
            PlaceLang::En
        } else {
            PlaceLang::Id
        },
        reviewed: inner.and_then(|q| q.reviewed),
        phases: inner.and_then(|q| q.phases),
        // BMKG extends this text as reports come in, so the longest is the fullest
        felt: alerts
            .iter()
            .filter_map(|a| a.alert.felt.as_ref())
            .max_by_key(|text| text.len())
            .cloned(),
        tsunami: alerts
            .iter()
            .map(|a| &a.alert)
            .find(|a| is_tsunami(a))
            .map(|a| Tsunami {
                subject: a.subject.clone(),
                headline: a.headline.clone(),
                ended: closes(a),
            }),
        first_seen: first,
        updated_at: updated,
        revised,
        id,
    })
}

pub fn is_tsunami(alert: &Alert) -> bool {
    alert.subject.to_lowercase().contains("tsunami")
}

/// Whether BMKG says with this message that the tsunami warning has ended.
pub fn closes(alert: &Alert) -> bool {
    alert.subject.contains("PD-4") || alert.headline.to_lowercase().contains("berakhir")
}

/// Whether BMKG changed what it had said about the quake itself. Its first magnitude is no such change, and neither is
/// what else comes later: a felt report, a tsunami message, another id, more stations.
fn is_revision(old: &Quake, new: &Quake) -> bool {
    let values = |q: &Quake| (q.time, q.lat, q.lon, q.depth, q.mag);
    old.mag.is_some() && values(old) != values(new)
}

/// Contract field names that differ. `firstSeen` and `updatedAt` are ours, not BMKG's, so they never count.
fn differences(a: &Quake, b: &Quake) -> Vec<&'static str> {
    [
        ("id", a.id != b.id),
        ("bmgId", a.bmg_id != b.bmg_id),
        ("wibIds", a.wib_ids != b.wib_ids),
        ("time", a.time != b.time),
        ("lat", a.lat != b.lat),
        ("lon", a.lon != b.lon),
        ("depth", a.depth != b.depth),
        ("mag", a.mag != b.mag),
        ("place", a.place != b.place),
        ("placeLang", a.place_lang != b.place_lang),
        ("reviewed", a.reviewed != b.reviewed),
        ("phases", a.phases != b.phases),
        ("felt", a.felt != b.felt),
        ("tsunami", a.tsunami != b.tsunami),
    ]
    .into_iter()
    .filter_map(|(name, differs)| differs.then_some(name))
    .collect()
}

#[cfg(test)]
mod tests;
