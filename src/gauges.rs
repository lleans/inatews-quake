//! Tide gauges that give their readings to anyone, from the monitoring facility of UNESCO's IOC: which there are, which
//! of their sensors work, and which are worth showing with a tsunami.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::catalog::Placed;
use crate::feeds::{Bad, long_enough, records};
use crate::model::OpenGauge;
use crate::parse::{is_code, on_earth, parts, short_place};
use crate::time::{DAY, Ms, parse_utc};
use crate::towns::km;

/// A sensor works when it has sent since the quake, or within this time.
const RECENT: Ms = 30 * DAY;
/// BMKG and IOC place the same gauge at most this far apart.
const SAME_KM: f64 = 3.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gauge {
    code: String,
    name: String,
    lat: f64,
    lon: f64,
    /// When each sensor for the height of the sea last sent.
    sensors: BTreeMap<String, Ms>,
}

#[derive(Debug, PartialEq)]
pub struct Place {
    name: String,
    lat: f64,
    lon: f64,
}

fn rows(body: &[u8]) -> Result<Vec<&RawValue>, Bad> {
    serde_json::from_slice(body).map_err(|_| Bad::Unreadable)
}

/// `service.php?query=stationlist`: where each gauge is, by code. It names only one of the sensors.
pub fn places(body: &[u8]) -> Result<BTreeMap<String, Place>, Bad> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Row {
        code: String,
        location: Option<String>,
        lat: f64,
        lon: f64,
    }
    let list = records(&rows(body)?, |row: Row| {
        let (lat, lon) = on_earth(row.lat, row.lon, 3)?;
        let name: Vec<String> = parts(&row.location.unwrap_or_default()).collect();
        let name = short_place(name.join(", "));
        is_code(&row.code).then_some((row.code, Place { name, lat, lon }))
    })?;
    Ok(list.into_iter().collect())
}

/// `service.php?query=sensorlist`: when each sensor for the height of the sea last sent, by gauge.
pub fn sensors(body: &[u8]) -> Result<BTreeMap<String, BTreeMap<String, Ms>>, Bad> {
    #[derive(Deserialize)]
    struct Row {
        code: String,
        sensortype: String,
        lasttime: Option<String>,
        units: Option<String>,
    }
    let list = records(&rows(body)?, |row: Row| {
        // others measure the battery or the rain, and the two of the buoys (prt, prte) the depth of the ocean
        let sea = matches!(row.units.as_deref(), Some("M" | "F")) && !row.sensortype.starts_with("prt");
        let sent = row.lasttime.as_deref().and_then(parse_utc);
        let sent = sent.filter(|_| sea && is_code(&row.code) && is_code(&row.sensortype));
        Some(sent.map(|at| (row.code, row.sensortype, at)))
    })?;
    let mut all: BTreeMap<String, BTreeMap<String, Ms>> = BTreeMap::new();
    for (code, sensor, at) in list.into_iter().flatten() {
        let last = all.entry(code).or_default().entry(sensor).or_insert(at);
        *last = at.max(*last);
    }
    Ok(all)
}

/// The gauges that are in both, by code. `had` is how many there were in the last list.
pub fn join(
    mut places: BTreeMap<String, Place>,
    sensors: BTreeMap<String, BTreeMap<String, Ms>>,
    had: usize,
) -> Result<Vec<Gauge>, Bad> {
    let gauge = |(code, sensors): (String, _)| {
        let Place { name, lat, lon } = places.remove(&code)?;
        let name = if name.is_empty() { code.clone() } else { name };
        Some(Gauge {
            code,
            name,
            lat,
            lon,
            sensors,
        })
    };
    let gauges: Vec<Gauge> = sensors.into_iter().filter_map(gauge).collect();
    if gauges.is_empty() {
        return Err(Bad::NoRecords);
    }
    long_enough(gauges.len(), had)?;
    Ok(gauges)
}

fn nearest<'a>(gauges: impl Iterator<Item = &'a Gauge>, at: (f64, f64)) -> Option<(f64, &'a Gauge)> {
    gauges
        .map(|g| (km((g.lat, g.lon), at), g))
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

/// Of all gauges that work, those which BMKG `measured` with, and the one nearest to the quake. The nearest first.
pub fn around(
    all: &[Gauge],
    quake: &impl Placed,
    measured: impl Iterator<Item = (f64, f64)>,
    now: Ms,
) -> Vec<OpenGauge> {
    let (time, lat, lon) = quake.at();
    let since = time.min(now - RECENT);
    let working: Vec<&Gauge> = all
        .iter()
        .filter(|g| g.sensors.values().any(|at| *at > since))
        .collect();
    let at_bmkgs = measured.filter_map(|at| {
        // a tenth of a degree is 11 km. This is quicker than the distance to every gauge on earth
        let near = working.iter().copied().filter(|g| (g.lat - at.0).abs() < 0.1);
        nearest(near, at).filter(|(km, _)| *km <= SAME_KM)
    });
    let to_quake = nearest(working.iter().copied(), (lat, lon));
    let chosen: BTreeMap<&str, &Gauge> = at_bmkgs
        .chain(to_quake)
        .map(|(_, gauge)| (gauge.code.as_str(), gauge))
        .collect();
    let mut chosen: Vec<&Gauge> = chosen.into_values().collect();
    chosen.sort_by(|a, b| km((a.lat, a.lon), (lat, lon)).total_cmp(&km((b.lat, b.lon), (lat, lon))));
    chosen.into_iter().map(|g| g.open(since)).collect()
}

impl Gauge {
    /// With its working sensors. Radar gives the cleanest curve, then pressure.
    fn open(&self, since: Ms) -> OpenGauge {
        let working = self.sensors.iter().filter(|(_, at)| **at > since);
        let mut sensors: Vec<String> = working.map(|(sensor, _)| sensor.clone()).collect();
        let order = |sensor: &String| ["rad", "prs"].iter().position(|s| s == sensor).unwrap_or(2);
        sensors.sort_by_key(order);
        OpenGauge {
            code: self.code.clone(),
            name: self.name.clone(),
            lat: self.lat,
            lon: self.lon,
            sensors,
        }
    }
}

#[cfg(test)]
pub mod tests;
