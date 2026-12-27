//! The world's seismographs that give their recordings to anyone, from EarthScope: which there are, which of them have
//! sent data lately, and which are around a quake. Pure state: lists go in, the stations of one quake come out.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::catalog::Placed;
use crate::feeds::{Bad, child, keep_if_sound, long_enough};
use crate::model::{Network, Seismograph, Seismographs, Station};
use crate::parse::{decode, is_code, non_empty, num, on_earth, round, short_place, squeeze};
use crate::time::{DAY, Ms, format, parse_utc};
use crate::towns::km;
use crate::upstream::EARTHSCOPE;

/// A station gives public data for a quake when it has sent some since the quake, or within this time.
const RECENT: Ms = 30 * DAY;
/// Around a quake: this many that give data, and this many that do not.
const GIVING: usize = 16;
const SILENT: usize = 3;
/// In a dense network the nearest ones would all show the same.
const APART_KM: f64 = 25.0;
/// A station of BMKG with the same code, this close, is the same instrument.
const SAME_KM: f64 = 5.0;
/// 50 degrees. Farther away the first wave of a quake is too weak.
const FAR_KM: f64 = 5_560.0;

/// Pages show a name up to its first comma, and these say nothing by themselves: "Northwest, Korovin Volcano, Alaska".
const DIRECTIONS: [&str; 8] = [
    "North",
    "Northeast",
    "East",
    "Southeast",
    "South",
    "Southwest",
    "West",
    "Northwest",
];

/// A station with an open channel for the ground's motion up and down (BHZ).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Open {
    /// Network and station: "AU.XMI".
    code: String,
    name: String,
    lat: f64,
    lon: f64,
    elevation: Option<f64>,
    start: Ms,
    /// When each of its instruments last sent data, by location code, which can be empty.
    seen: BTreeMap<String, Ms>,
}

impl Open {
    fn at(&self) -> (f64, f64) {
        (self.lat, self.lon)
    }

    fn last_seen(&self) -> Option<Ms> {
        self.seen.values().max().copied()
    }

    fn gives(&self, quake: Ms, now: Ms) -> bool {
        let seen = self.last_seen();
        seen.is_some_and(|seen| seen > quake || now - seen < RECENT)
    }

    /// Of several instruments the first of those that still send.
    fn location(&self) -> Option<&String> {
        let last = self.last_seen()?;
        let still = self.seen.iter().find(|(_, at)| last - **at <= DAY);
        still.map(|(location, _)| location)
    }
}

/// When the instruments of many stations last sent data.
pub type Seen = BTreeMap<String, BTreeMap<String, Ms>>;

pub type Networks = BTreeMap<String, Network>;

#[derive(Default, Serialize, Deserialize)]
pub struct World {
    stations: Vec<Open>,
    networks: Networks,
}

/// A station that may be shown with a quake.
struct Candidate<'a> {
    km: f64,
    code: &'a str,
    name: &'a str,
    at: (f64, f64),
    /// None for a station of BMKG, which gives its recordings to nobody.
    open: Option<&'a Open>,
}

impl<'a> Candidate<'a> {
    fn open(s: &'a Open, quake: (f64, f64)) -> Self {
        Self {
            km: km(quake, s.at()),
            code: &s.code,
            name: &s.name,
            at: s.at(),
            open: Some(s),
        }
    }

    fn own(s: &'a Station, quake: (f64, f64)) -> Self {
        let at = (s.lat, s.lon);
        Self {
            km: km(quake, at),
            code: &s.code,
            name: &s.name,
            at,
            open: None,
        }
    }
}

fn nearest_first(list: &mut [Candidate]) {
    list.sort_by(|a, b| a.km.total_cmp(&b.km).then_with(|| a.code.cmp(b.code)));
}

/// Adds the nearest `most` of `from`, none of them next to one that is there already.
fn choose<'a>(chosen: &mut Vec<Candidate<'a>>, from: impl Iterator<Item = Candidate<'a>>, most: usize) {
    let mut from: Vec<Candidate> = from.filter(|c| c.km <= FAR_KM).collect();
    nearest_first(&mut from);
    let full = chosen.len() + most;
    for candidate in from {
        if chosen.len() == full {
            break;
        }
        if chosen.iter().all(|c| km(c.at, candidate.at) >= APART_KM) {
            chosen.push(candidate);
        }
    }
}

impl World {
    /// A new list of stations. What is known about their data stays.
    pub fn renew(&mut self, mut list: Vec<Open>) -> Result<(), Bad> {
        long_enough(list.len(), self.stations.len())?;
        let mut seen: Seen = self.stations.drain(..).map(|s| (s.code, s.seen)).collect();
        for station in &mut list {
            station.seen = seen.remove(&station.code).unwrap_or_default();
        }
        self.stations = list;
        Ok(())
    }

    pub fn name(&mut self, networks: Networks) {
        self.networks = networks;
    }

    pub fn saw(&mut self, mut seen: Seen, now: Ms) {
        for station in &mut self.stations {
            for (location, at) in seen.remove(&station.code).unwrap_or_default() {
                // a station's clock can be wrong
                let at = at.min(now);
                let last = station.seen.entry(location).or_insert(at);
                *last = at.max(*last);
            }
        }
    }

    /// The nearest stations that give public data, and a few that do not, BMKG's `own` among them. None before there is
    /// a list, and one of those that say who sends data: until then nobody knows which are which.
    pub fn near(&self, quake: &impl Placed, own: &[Station], now: Ms) -> Option<Seismographs> {
        if self.stations.iter().all(|s| s.seen.is_empty()) {
            return None;
        }
        let (time, lat, lon) = quake.at();
        let there = self.stations.iter().filter(|s| s.start <= time);
        let (giving, silent): (Vec<&Open>, Vec<&Open>) = there.partition(|s| s.gives(time, now));

        // an instrument can be in both lists. It counts once, and as open when it gives data
        let by_code: HashMap<&str, &Station> = own.iter().map(|s| (s.code.as_str(), s)).collect();
        let twin = |s: &Open| {
            let (_, code) = s.code.split_once('.')?;
            let own = by_code.get(code)?;
            (km(s.at(), (own.lat, own.lon)) < SAME_KM).then_some(own.code.as_str())
        };
        let open_too: HashSet<&str> = giving.iter().filter_map(|s| twin(s)).collect();

        let here = (lat, lon);
        let silent = silent.into_iter().filter(|s| twin(s).is_none());
        let of_bmkg = own
            .iter()
            .filter(|s| !s.doubtful && !open_too.contains(s.code.as_str()));
        let mut chosen = Vec::new();
        choose(
            &mut chosen,
            giving.into_iter().map(|s| Candidate::open(s, here)),
            GIVING,
        );
        let silent = silent
            .map(|s| Candidate::open(s, here))
            .chain(of_bmkg.map(|s| Candidate::own(s, here)));
        choose(&mut chosen, silent, SILENT);
        nearest_first(&mut chosen);

        let stations: Vec<Seismograph> = chosen
            .iter()
            .map(|c| {
                let giving = c.open.filter(|s| s.gives(time, now));
                Seismograph {
                    code: c.code.to_string(),
                    name: c.name.to_string(),
                    lat: c.at.0,
                    lon: c.at.1,
                    elevation: c.open.and_then(|s| s.elevation),
                    public_data: giving.is_some(),
                    location: giving.and_then(Open::location).cloned(),
                }
            })
            .collect();
        let credited = stations.iter().filter(|s| s.public_data).filter_map(|s| {
            let (code, _) = s.code.split_once('.')?;
            Some((code.to_string(), self.networks.get(code)?.clone()))
        });
        Some(Seismographs {
            networks: credited.collect(),
            stations,
        })
    }
}

/// What EarthScope has at `level`: the "station"s with an open vertical channel, or their "network"s.
pub fn url(level: &str, format: &str, now: Ms) -> String {
    let today = day(now);
    format!(
        "{EARTHSCOPE}/fdsnws/station/1/query?level={level}&channel=BHZ&format={format}\
         &includerestricted=false&endafter={today}"
    )
}

/// How much of a day each channel has. Six days back, as some stations send their data late.
pub fn measured_url(now: Ms) -> String {
    let (from, to) = (day(now - 6 * DAY), day(now - 5 * DAY));
    format!(
        "{EARTHSCOPE}/mustang/measurements/1/query?metric=percent_availability&cha=BHZ&format=text\
         &timewindow={from}T00:00:00,{to}T00:00:00&nodata=404"
    )
}

/// "2026-12-26"
fn day(at: Ms) -> String {
    format(at).chars().take(10).collect()
}

/// EarthScope's list of stations, one per line:
/// `AU|XMI|-10.4501|105.6884|252.0|Christmas Island Airport|2005-06-08T00:00:00.0000|2599-12-31T23:59:59.0000`
pub fn stations(body: &[u8]) -> Result<Vec<Open>, Bad> {
    let text = decode(body);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .collect();
    let mut list = keep_if_sound(
        lines.iter().filter_map(|line| station(line)).collect(),
        lines.len(),
    )?;
    // when a code is there twice, the newer station has it now
    list.sort_by_key(|s| s.start);
    let by_code: BTreeMap<String, Open> = list.into_iter().map(|s| (s.code.clone(), s)).collect();
    Ok(by_code.into_values().collect())
}

fn station(line: &str) -> Option<Open> {
    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
    let [network, code, lat, lon, elevation, site, start, ..] = cells.as_slice() else {
        return None;
    };
    let (lat, lon) = on_earth(num(lat)?, num(lon)?, 4)?;
    let start = parse_utc(start)?;
    let elevation = num(elevation).filter(|m| (-11_000.0..=9_000.0).contains(m));
    (is_code(network) && is_code(code)).then(|| Open {
        code: format!("{network}.{code}"),
        name: short_place(readable(site, code)),
        lat,
        lon,
        elevation: elevation.map(|m| round(m, 1)),
        start,
        seen: BTreeMap::new(),
    })
}

/// "GEOFON/BMKG Station Jajag, Java" and "CHRISTMAS ISLAND" as one would write them. The code when it is no name.
fn readable(site: &str, code: &str) -> String {
    let capital = |c: char| c.is_ascii_uppercase();
    let site = squeeze(site);
    let mut name = site.trim_matches([' ', ',', '.']);
    if let Some((owner, rest)) = name.split_once(" Station ")
        && !owner.contains(' ')
        && owner.split(|c| !capital(c)).any(|run| run.len() >= 3)
        && rest.starts_with(capital)
    {
        name = rest;
    }
    let has_small = name
        .split(|c: char| !c.is_ascii_lowercase())
        .any(|run| run.len() >= 2);
    if !has_small && (name.chars().count() < 6 || name.contains(|c: char| c.is_ascii_digit())) {
        return code.to_string();
    }
    let word = |run: &str| match run.split_at_checked(1) {
        Some((first, rest)) if rest.chars().filter(|c| capital(*c)).count() >= 2 => {
            format!("{first}{}", rest.to_ascii_lowercase())
        }
        _ => run.to_string(),
    };
    let name = if has_small {
        name.to_string()
    } else {
        name.split_inclusive(|c| !capital(c)).map(word).collect()
    };
    match name.split_once(", ") {
        Some((first, rest)) if DIRECTIONS.contains(&first) => format!("{first} {rest}"),
        _ => name,
    }
}

/// How much of a day each channel has, from EarthScope's MUSTANG:
/// `"92.559","AI.BELA.04.BHZ.M","2026/12/20 00:00:00","2026/12/20 23:59:59","2026/12/22 03:06:27"`
pub fn measured(body: &[u8]) -> Result<Seen, Bad> {
    seen(decode(body).lines().filter_map(|line| {
        let line = line.trim().strip_prefix('"')?.strip_suffix('"')?;
        let cells: Vec<&str> = line.split("\",\"").collect();
        let [percent, channel, _, end, ..] = cells.as_slice() else {
            return None;
        };
        let codes: Vec<&str> = channel.split('.').collect();
        let [network, station, location, ..] = codes.as_slice() else {
            return None;
        };
        let end = parse_utc(&end.replace('/', "-"))?;
        (num(percent)? > 0.0).then_some(([*network, *station, *location], end))
    }))
}

/// What EarthScope receives right now:
/// `FDSN:AF_RUDU_00_B_H_Z/MSEED 2026-12-26T07:39:21.650000Z 2026-12-26T09:24:50.100000Z`
pub fn streams(body: &[u8]) -> Result<Seen, Bad> {
    seen(decode(body).lines().filter_map(|line| {
        let mut cells = line.split_whitespace();
        let channel = cells.next()?.strip_prefix("FDSN:")?.split('/').next()?;
        let codes: Vec<&str> = channel.split('_').collect();
        let [network, station, location, "B", "H", "Z"] = codes.as_slice() else {
            return None;
        };
        Some(([*network, *station, *location], parse_utc(cells.nth(1)?)?))
    }))
}

fn seen<'a>(rows: impl Iterator<Item = ([&'a str; 3], Ms)>) -> Result<Seen, Bad> {
    let mut all = Seen::new();
    for ([network, station, location], at) in rows {
        if location.is_empty() || is_code(location) {
            let station = all.entry(format!("{network}.{station}")).or_default();
            let last = station.entry(location.to_string()).or_insert(at);
            *last = at.max(*last);
        }
    }
    if all.is_empty() {
        Err(Bad::NoRecords)
    } else {
        Ok(all)
    }
}

/// The names and DOIs of networks, from EarthScope's StationXML.
pub fn networks(body: &[u8]) -> Result<Networks, Bad> {
    let text = decode(body);
    let doc = roxmltree::Document::parse(&text).map_err(|_| Bad::Unreadable)?;
    let all: Networks = doc
        .root_element()
        .children()
        .filter_map(|network| {
            let code = network.attribute("code").filter(|code| is_code(code))?;
            let name = squeeze(&child(network, "Description"));
            // "Erebus Backbone Network (EBN)"
            let name = match name.rsplit_once(" (") {
                Some((long, short)) if short.find([')', '(']) == Some(short.len() - 1) => long,
                _ => &name,
            };
            let doi = network
                .children()
                .find(|n| n.tag_name().name() == "Identifier" && n.attribute("type") == Some("DOI"))
                .and_then(|n| n.text())
                .map(str::trim);
            Some((
                code.to_string(),
                Network {
                    name: short_place(non_empty(name.to_string())?),
                    doi: doi.filter(|doi| is_doi(doi)).map(str::to_string),
                },
            ))
        })
        .collect();
    if all.is_empty() {
        Err(Bad::NoRecords)
    } else {
        Ok(all)
    }
}

/// Pages make an address of it.
fn is_doi(text: &str) -> bool {
    text.starts_with("10.") && text.len() <= 100 && text.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests;
