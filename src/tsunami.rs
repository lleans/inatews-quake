//! Tsunami events, joined from BMKG's warning messages. BMKG's list holds the last 30 messages, so what was read
//! once is kept for good. Pure state, like the catalogue: messages go in, one finished answer comes out.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::catalog::{Placed, closes, gap_within};
use crate::feeds::AlertRecord;
use crate::gauges::{self, Gauge};
use crate::model::{
    PlaceLang, TsunamiEvent, TsunamiGauge, TsunamiLevel, TsunamiList, TsunamiMaps, TsunamiMessage,
    TsunamiState, TsunamiZone,
};
use crate::parse::{non_empty, num, on_earth, squeeze};
use crate::time::{DAY, MINUTE, Ms, parse_wib, parse_wib_id};
use crate::towns::km;
use crate::upstream::url;

/// Messages are about the same quake within these limits. BMKG's revisions so far moved the origin by up to 2 s and
/// 16 km; a hasty first location can be 150 km off, which shifts its time by some 20 s. The time limit is tight,
/// because a mix-up is dangerous: the closing message of one quake would end the warning of another. The opposite
/// mistake only shows one quake as two events.
const SAME_EVENT_TIME: Ms = MINUTE;
const SAME_EVENT_KM: f64 = 200.0;

/// Without a closing message, an event counts as active this long after its newest message.
const ACTIVE_FOR: Ms = DAY;

/// Read at most, so that a broken file cannot use up the CPU time: zones and gauges of one message (BMKG's have up
/// to a few hundred), and messages of one file (BMKG's list holds 30).
const MAX_ROWS: usize = 5_000;
const MAX_MESSAGES: usize = 500;

/// The part of a message that only tsunami messages have.
#[derive(Debug, Default, PartialEq)]
pub struct Warning {
    maps: TsunamiMaps,
    zones: Vec<TsunamiZone>,
    gauges: Vec<TsunamiGauge>,
}

impl Warning {
    /// Every argument looks up fields by name, which JSON and XML spell the same way: those of the message, of each
    /// `wzarea` and of each `obsarea`. A zone or gauge that cannot be read is left out, the others stay.
    pub fn read<F: Fn(&str) -> String>(
        field: impl Fn(&str) -> String,
        areas: impl Iterator<Item = F>,
        gauges: impl Iterator<Item = F>,
    ) -> Self {
        let map = |name| map_url(&field(name));
        // BMKG sometimes lists a coast twice
        let mut listed = HashSet::new();
        let zones: Vec<TsunamiZone> = areas
            .take(MAX_ROWS)
            .filter_map(zone)
            .filter(|zone| listed.insert(zone.clone()))
            .collect();
        let mut gauges: Vec<TsunamiGauge> = gauges.take(MAX_ROWS).filter_map(gauge).collect();
        gauges.sort_by(|a, b| b.height.total_cmp(&a.height));
        Self {
            maps: TsunamiMaps {
                warning: map("wzmap"),
                arrival: map("ttmap"),
                height: map("sshmap"),
            },
            zones,
            gauges,
        }
    }
}

fn map_url(file: &str) -> Option<String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
    (file.ends_with(".png") && file.bytes().all(plain)).then(|| url(file))
}

fn zone(field: impl Fn(&str) -> String) -> Option<TsunamiZone> {
    Some(TsunamiZone {
        province: squeeze(&field("province")),
        district: non_empty(squeeze(&field("district")))?,
        level: match field("level").trim().to_ascii_uppercase().as_str() {
            "AWAS" => TsunamiLevel::Awas,
            "SIAGA" => TsunamiLevel::Siaga,
            "WASPADA" => TsunamiLevel::Waspada,
            _ => return None,
        },
        arrival_at: parse_wib(&field("date"), &field("time")),
    })
}

/// BMKG gave the Biak gauge the position of Halmahera Barat, 1,000 km away (message 20251010124436). Neither IOC nor
/// UHSLC lists a gauge in Biak, so this is its harbour (Pelabuhan Biak in OpenStreetMap), not a surveyed position.
const BIAK_HARBOUR: (f64, f64) = (-1.186, 136.076);
const BIAK_MAX_KM: f64 = 100.0;

/// The position of a gauge, put right where BMKG's is known to be wrong. A plausible one is never touched.
fn in_place(name: &str, at: (f64, f64)) -> (f64, f64) {
    // BMKG also writes names as "MANADO,INDONESIA"
    let place = name.split(',').next().unwrap_or(name).trim();
    if place.eq_ignore_ascii_case("BIAK") && km(at, BIAK_HARBOUR) > BIAK_MAX_KM {
        BIAK_HARBOUR
    } else {
        at
    }
}

fn gauge(field: impl Fn(&str) -> String) -> Option<TsunamiGauge> {
    let (lat, lon) = (num(&field("loclatitude"))?, num(&field("loclongitude"))?);
    // whole messages have the two swapped; in Indonesia that is always plain to see
    let (lat, lon) = if lat.abs() > 90.0 { (lon, lat) } else { (lat, lon) };
    let name = non_empty(squeeze(&field("location")))?;
    let (lat, lon) = in_place(&name, on_earth(lat, lon, 3)?);
    Some(TsunamiGauge {
        name,
        lat,
        lon,
        height: num(&field("height")).filter(|h| (0.0..=100.0).contains(h))?,
        at: parse_wib(&field("date"), &field("time")),
    })
}

/// One message, with what the contract says about the event as a whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    time: Ms,
    depth: Option<f64>,
    place: String,
    /// BMKG's "the warning has ended".
    closing: bool,
    message: TsunamiMessage,
}

impl Message {
    pub fn new(record: &AlertRecord, warning: Warning) -> Self {
        let alert = &record.alert;
        let stage = alert.subject.split_whitespace().find(|w| w.starts_with("PD-"));
        Self {
            time: record.time,
            depth: record.depth,
            place: alert.area.clone(),
            closing: closes(alert),
            message: TsunamiMessage {
                wib_id: alert.wib_id.clone(),
                stage: stage.unwrap_or(&alert.subject).to_string(),
                sent_at: alert.sent_at,
                headline: alert.headline.clone(),
                mag: record.mag,
                lat: record.lat,
                lon: record.lon,
                maps: warning.maps,
                zones: warning.zones,
                gauges: warning.gauges,
            },
        }
    }

    fn sent(&self) -> Ms {
        let named = || parse_wib_id(&self.message.wib_id);
        self.message.sent_at.or_else(named).unwrap_or(self.time)
    }
}

impl Placed for Message {
    fn at(&self) -> (Ms, f64, f64) {
        (self.time, self.message.lat, self.message.lon)
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    /// Upload time of the file it came from.
    version: i64,
    message: Message,
}

#[derive(Serialize, Deserialize)]
struct Event {
    /// Given once. An older message that turns up later does not change it: links use it.
    id: String,
    /// By alert id, which is the time of sending, so the last one is the newest.
    messages: BTreeMap<String, Stored>,
}

impl Event {
    fn newest_first(&self) -> impl Iterator<Item = &Message> {
        self.messages.values().rev().map(|stored| &stored.message)
    }

    /// The state, and until when it holds if BMKG sends nothing more. The newest message decides, so a warning that
    /// follows a closing message counts as active again.
    fn state(&self, now: Ms) -> (TsunamiState, Ms) {
        match self.newest_first().next() {
            Some(m) if m.closing => (TsunamiState::Ended, Ms::MAX),
            Some(m) if now < m.sent() + ACTIVE_FOR => (TsunamiState::Active, m.sent() + ACTIVE_FOR),
            _ => (TsunamiState::Unknown, Ms::MAX),
        }
    }
}

/// What BMKG says now about the tsunami of one quake.
#[derive(Debug, Clone, PartialEq)]
pub struct Warned {
    /// The newest message. If it lists no coasts, as the closing one, they are those of the last that did. Its gauges
    /// are all that were listed up to it, as BMKG does not repeat every one. Highest first.
    pub message: TsunamiMessage,
    pub ended: bool,
    /// Of all messages about it. They can belong to two quakes of the list, when BMKG gave the quake a new id.
    pub ids: Vec<String>,
}

impl Warned {
    fn new(event: &Event, message: &Message) -> Self {
        let until = message.message.wib_id.as_str();
        let earlier = || {
            event
                .newest_first()
                .map(|m| &m.message)
                .filter(|m| m.wib_id.as_str() <= until)
        };
        let mut out = message.message.clone();
        if let Some(m) = earlier().find(|m| !m.zones.is_empty()) {
            out.zones.clone_from(&m.zones);
        }
        // each as the newest message that lists it has it, also when that is lower: BMKG may have put it right
        let mut named = HashSet::new();
        let gauges = earlier().flat_map(|m| &m.gauges);
        out.gauges = gauges.filter(|g| named.insert(&g.name)).cloned().collect();
        out.gauges.sort_by(|a, b| b.height.total_cmp(&a.height));
        Self {
            message: out,
            ended: message.closing,
            ids: event.messages.keys().cloned().collect(),
        }
    }

    /// BMKG's worst level for a coast: 1 Waspada, 2 Siaga, 3 Awas. 0 when it lists none.
    pub fn step(&self) -> usize {
        let step = |zone: &TsunamiZone| match zone.level {
            TsunamiLevel::Waspada => 1,
            TsunamiLevel::Siaga => 2,
            TsunamiLevel::Awas => 3,
        };
        self.message.zones.iter().map(step).max().unwrap_or(0)
    }

    pub fn highest(&self) -> Option<&TsunamiGauge> {
        self.message.gauges.first()
    }
}

/// The finished answer, ready to send.
#[derive(Serialize, Deserialize)]
pub struct Prepared {
    pub body: String,
    /// When it was made: the version browsers ask about.
    pub made: Ms,
    /// When a state in it runs out.
    pub until: Ms,
    /// The quake of each event, in the order of `Tsunamis::events`. An answer stored before there were `openGauges` has
    /// this under another name. So it cannot be read, and is made again.
    quakes: Vec<Option<String>>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Tsunamis {
    events: Vec<Event>,
}

impl Tsunamis {
    /// Returns the alert ids of messages that are new or say something else than before.
    pub fn add(&mut self, mut list: Vec<Message>, version: i64) -> Vec<String> {
        // oldest first, so that an event gets the id of its first message
        list.sort_by(|a, b| a.message.wib_id.cmp(&b.message.wib_id));
        // each is compared with all that are kept; of too many, the newest matter
        list.drain(..list.len().saturating_sub(MAX_MESSAGES));
        let mut changed = Vec::new();
        for mut message in list {
            let id = message.message.wib_id.clone();
            if let Some(old) = self.events.iter_mut().find_map(|e| e.messages.get_mut(&id)) {
                // the same message comes in two files; a copy without the lists must not empty them
                let (new, had) = (&mut message.message, &old.message.message);
                if new.zones.is_empty() {
                    new.zones.clone_from(&had.zones);
                }
                if new.gauges.is_empty() {
                    new.gauges.clone_from(&had.gauges);
                }
                if version < old.version || message == old.message {
                    continue;
                }
                *old = Stored { version, message };
            } else {
                let closest = self
                    .events
                    .iter_mut()
                    .filter_map(|event| {
                        let gaps = event
                            .newest_first()
                            .filter_map(|m| gap_within(m, &message, SAME_EVENT_TIME, SAME_EVENT_KM));
                        Some((gaps.min_by(f64::total_cmp)?, event))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let stored = Stored { version, message };
                match closest {
                    Some((_, event)) => {
                        event.messages.insert(id.clone(), stored);
                    }
                    None => self.events.push(Event {
                        id: id.clone(),
                        messages: [(id.clone(), stored)].into(),
                    }),
                }
            }
            changed.push(id);
        }
        changed
    }

    /// The tsunami of the quake with these alert ids, the newest first.
    pub fn about(&self, wib_ids: &[String]) -> Option<Warned> {
        let named = |id| self.events.iter().find(|e| e.messages.contains_key(id));
        let event = wib_ids.iter().find_map(named)?;
        Some(Warned::new(event, event.newest_first().next()?))
    }

    /// The other messages about the same tsunami, the nearest in time first, the earlier of two.
    pub fn beside(&self, wib_id: &str) -> Vec<TsunamiMessage> {
        let Some(event) = self.events.iter().find(|e| e.messages.contains_key(wib_id)) else {
            return Vec::new();
        };
        let at = event.messages.keys().take_while(|id| *id != wib_id).count();
        let mut others: Vec<(usize, &Stored)> = event
            .messages
            .values()
            .enumerate()
            .filter(|(i, _)| *i != at)
            .map(|(i, stored)| (2 * i.abs_diff(at) + usize::from(i > at), stored))
            .collect();
        others.sort_by_key(|(away, _)| *away);
        others
            .into_iter()
            .map(|(_, s)| s.message.message.clone())
            .collect()
    }

    /// The last tsunami as it was before the first measurements, to try messages with.
    pub fn example(&self) -> Option<Warned> {
        let time = |e: &&Event| e.newest_first().next().map(|m| m.time);
        let event = self.events.iter().max_by_key(time)?;
        let warnings = || event.newest_first().filter(|m| !m.closing);
        let early = warnings().find(|m| m.message.gauges.is_empty());
        Some(Warned::new(event, early.or_else(|| warnings().next())?))
    }

    /// Makes the answer again if a message or the list of `gauges` changed, a quake has another id now, or a state ran
    /// out. None: `old` still holds, or no message was ever read, and an empty answer would say "there was no tsunami".
    /// `quake_id` turns an alert id into what `/v1/quakes/{id}` can open.
    pub fn prepare(
        &self,
        old: Option<&Prepared>,
        changed: bool,
        gauges: &[Gauge],
        quake_id: impl Fn(&str) -> Option<String>,
        now: Ms,
    ) -> Option<Prepared> {
        let quakes: Vec<Option<String>> = self
            .events
            .iter()
            .map(|e| e.messages.keys().rev().find_map(|id| quake_id(id)))
            .collect();
        let holds = old.is_some_and(|p| !changed && now < p.until && p.quakes == quakes);
        if holds || self.events.is_empty() {
            return None;
        }
        let until = self.events.iter().map(|e| e.state(now).1).min()?;
        let mut events: Vec<TsunamiEvent> = self
            .events
            .iter()
            .zip(&quakes)
            .filter_map(|(event, quake_id)| {
                let newest = event.newest_first().next()?;
                let measured = event.newest_first().flat_map(|m| &m.message.gauges);
                Some(TsunamiEvent {
                    id: &event.id,
                    quake_id: quake_id.as_deref(),
                    state: event.state(now).0,
                    time: newest.time,
                    lat: newest.message.lat,
                    lon: newest.message.lon,
                    depth: newest.depth,
                    mag: newest.message.mag,
                    place: &newest.place,
                    place_lang: PlaceLang::Id,
                    messages: event.newest_first().map(|m| &m.message).collect(),
                    open_gauges: gauges::around(gauges, newest, measured.map(|g| (g.lat, g.lon)), now),
                })
            })
            .collect();
        events.sort_by_key(|e| Reverse(e.time));
        let body = serde_json::to_string(&TsunamiList {
            generated_at: now,
            events,
        });
        Some(Prepared {
            body: body.ok()?,
            made: now,
            until,
            quakes,
        })
    }
}

#[cfg(test)]
mod tests;
