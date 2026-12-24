//! The owner's area alerts: which quakes they match, what was told, and what still has to be sent. No I/O.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{Quake, Tsunami};
use crate::template;
use crate::time::{DAY, HOUR, MINUTE, Ms, SECOND, format as iso_text, iso_opt};
use crate::towns::{km, nearest};
use crate::tsunami::Warned;

const MAX_WATCHES: usize = 20;
const MAX_HOOKS: usize = 3;
const MAX_ADDRESS: usize = 500;
const MAX_NAME: usize = 60;
/// BMKG names every gauge in its headline, which can take over 1,000 characters. Telegram refuses a picture's text of
/// more than 1,024, and the rest of ours can take 430.
const MAX_HEADLINE: usize = 500;
/// How far "near" reaches, as on the website.
const NEAR_KM: f64 = 300.0;
/// Older quakes that BMKG adds late are not worth an alarm, unless its tsunami warning is in force.
const RECENT: Ms = 30 * MINUTE;
/// For everything about a tsunami. A warning can last most of a day.
pub const TSUNAMI_RECENT: Ms = DAY;
/// A new highest measurement is news when it is this many metres and this many times higher than the last one told.
const HIGHER: (f64, f64) = (0.2, 1.25);
/// Waits after a failed attempt. After the last one the message is given up.
const RETRY: [Ms; 4] = [10 * SECOND, 30 * SECOND, 2 * MINUTE, 10 * MINUTE];
/// Sent in one round, to stay far below the 50 requests one run may make.
const PER_ROUND: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Area {
    Near {
        lat: f64,
        lon: f64,
    },
    Box {
        west: f64,
        south: f64,
        east: f64,
        north: f64,
    },
}

impl Area {
    fn usable(&self) -> bool {
        let lat = |v: f64| (-90.0..=90.0).contains(&v);
        let lon = |v: f64| (-540.0..=540.0).contains(&v);
        match *self {
            Self::Near { lat: a, lon: o } => lat(a) && lon(o),
            Self::Box {
                west,
                south,
                east,
                north,
            } => lat(south) && lat(north) && lon(west) && lon(east) && south < north && west < east,
        }
    }

    fn contains(&self, at: (f64, f64)) -> bool {
        match *self {
            Self::Near { lat, lon } => km((lat, lon), at) <= NEAR_KM,
            Self::Box {
                west,
                south,
                east,
                north,
            } => {
                // the box may lie across the date line
                let middle = f64::midpoint(west, east);
                let lon = middle + (at.1 - middle + 180.0).rem_euclid(360.0) - 180.0;
                (west..=east).contains(&lon) && (south..=north).contains(&at.0)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    #[serde(with = "iso_opt")]
    pub at: Option<Ms>,
    pub ok: bool,
    /// For the owner: what the other side answered, or why it did not work.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    pub id: String,
    pub address: String,
    pub template: String,
    pub last: Option<Sent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watch {
    pub id: String,
    pub name: String,
    pub area: Area,
    pub min_mag: f64,
    pub on: bool,
    pub hooks: Vec<Hook>,
    /// Quakes first seen before this are no news to it: it was made, moved or switched on then. A warning in force is.
    since: Ms,
}

/// What the owner sends to make or change an alert.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Wanted {
    name: String,
    area: Area,
    min_mag: f64,
    on: bool,
    hooks: Vec<WantedHook>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WantedHook {
    id: String,
    /// Left out to keep the stored one, which is never given out again.
    address: Option<String>,
    template: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Event {
    Quake,
    Tsunami,
}

/// What a tsunami message is about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum News {
    #[default]
    First,
    /// BMKG's level went up, and with it the height it expects.
    Raised,
    /// The first measurements, or a clearly higher one.
    Measured,
    Ended,
    Test,
}

impl News {
    pub fn title(self) -> &'static str {
        match self {
            Self::First => "Tsunami warning",
            Self::Raised => "Warning raised",
            Self::Measured => "Measured at the coast",
            Self::Ended => "Warning ended",
            Self::Test => "Tsunami test",
        }
    }
}

/// BMKG's three classes. Its levels Waspada, Siaga and Awas mean these heights.
pub const EXPECTED: [&str; 3] = ["under 0.5 m", "0.5\u{2013}3 m", "over 3 m"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Told {
    watch: String,
    /// All ids of the quake and of its tsunami: BMKG lists one under several, and they arrive one after the other.
    ids: Vec<String>,
    at: Ms,
    tsunami: bool,
    /// What the tsunami messages said so far: BMKG's level, the highest measurement, and that it is over.
    #[serde(default)]
    step: usize,
    #[serde(default)]
    highest: f64,
    #[serde(default)]
    ended: bool,
}

/// Whether BMKG's warning is there and has not ended. The message that ends it can be at another entry of the quake.
fn in_force(quake: &Quake, warned: Option<&Warned>) -> bool {
    let ended = |t: &Tsunami| warned.map_or(t.ended, |w| w.ended);
    quake.tsunami.as_ref().is_some_and(|t| !ended(t))
}

impl Told {
    /// What there is to say now that was not said yet. It counts as said from here on.
    fn news(&mut self, quake: &Quake, warned: Option<&Warned>) -> Option<News> {
        quake.tsunami.as_ref()?;
        if !in_force(quake, warned) {
            let news = self.tsunami && !self.ended;
            self.ended = true;
            return news.then_some(News::Ended);
        }
        let step = warned.map_or(0, Warned::step);
        let highest = warned.and_then(Warned::highest).map_or(0.0, |g| g.height);
        let (more, times) = HIGHER;
        let higher = highest >= self.highest + more && highest >= self.highest * times;
        let news = if !self.tsunami || self.ended {
            News::First
        } else if step > self.step.max(1) {
            News::Raised
        } else if higher || (self.highest == 0.0 && highest > 0.0) {
            News::Measured
        } else {
            return None;
        };
        // of a warning that comes back nothing was told yet
        let before = if news == News::First { 0 } else { self.step };
        (self.tsunami, self.ended) = (true, false);
        (self.step, self.highest) = (step.max(before), highest);
        Some(news)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub watch: String,
    pub hook: String,
    /// One of its ids. About a tsunami that of BMKG's newest message, which stays when the quake gets another.
    pub quake: String,
    pub event: Event,
    #[serde(default)]
    pub news: News,
    tries: usize,
    at: Ms,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Watchdog {
    watches: Vec<Watch>,
    told: Vec<Told>,
    tasks: Vec<Task>,
}

/// Made by the website: letters and digits.
pub fn is_id(id: &str) -> bool {
    (8..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The host of an https address, and the port if it names one.
fn server(address: &str) -> Option<(&str, Option<&str>)> {
    let (scheme, rest) = address.split_once("://")?;
    let server = rest.split(['/', '?', '#']).next()?;
    let with_port = server.split_once(':').map(|(host, port)| (host, Some(port)));
    scheme
        .eq_ignore_ascii_case("https")
        .then(|| with_port.unwrap_or((server, None)))
}

/// Only https and a plain host name. A Worker cannot reach private networks; this also refuses typing mistakes.
fn is_address(address: &str) -> bool {
    let Some((host, port)) = server(address) else {
        return false;
    };
    let is_port = |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|p| p > 0);
    address.len() <= MAX_ADDRESS
        && address.bytes().all(|b| b.is_ascii_graphic())
        && port.is_none_or(is_port)
        && host.contains('.')
        && host.bytes().any(|b| b.is_ascii_alphabetic())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

impl Watchdog {
    pub fn watches(&self) -> bool {
        self.watches.iter().any(|w| w.on)
    }

    pub fn get(&self, id: &str) -> Option<&Watch> {
        self.watches.iter().find(|w| w.id == id)
    }

    /// `samples` are what templates are tried with, so that one with a mistake is never stored.
    pub fn put(&mut self, id: &str, wanted: Wanted, samples: &[Value], now: Ms) -> Result<(), String> {
        let old = self.get(id).cloned();
        if old.is_none() && self.watches.len() >= MAX_WATCHES {
            return Err(format!("There is room for {MAX_WATCHES} alerts."));
        }
        let name = wanted.name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(format!("Give it a name of up to {MAX_NAME} characters."));
        }
        if !wanted.area.usable() {
            return Err("Choose an area.".into());
        }
        if !(0.0..=10.0).contains(&wanted.min_mag) {
            return Err("The magnitude must be from 0 to 10.".into());
        }
        if !(1..=MAX_HOOKS).contains(&wanted.hooks.len()) {
            return Err(format!("An alert has 1 to {MAX_HOOKS} webhooks."));
        }
        let mut hooks: Vec<Hook> = Vec::new();
        for (i, hook) in wanted.hooks.into_iter().enumerate() {
            let n = i + 1;
            if !is_id(&hook.id) || hooks.iter().any(|h| h.id == hook.id) {
                return Err(format!("Webhook {n}: its id is not usable."));
            }
            let before = old
                .as_ref()
                .and_then(|w| w.hooks.iter().find(|h| h.id == hook.id));
            let address = match (hook.address, before) {
                (Some(new), _) if is_address(new.trim()) => new.trim().to_string(),
                (None, Some(before)) => before.address.clone(),
                _ => {
                    return Err(format!("Webhook {n}: this is not a complete https:// address."));
                }
            };
            for sample in samples {
                if let Err(why) = template::message(&hook.template, sample) {
                    return Err(format!("Webhook {n}: {}", describe(&why)));
                }
            }
            hooks.push(Hook {
                last: before
                    .filter(|h| h.address == address)
                    .and_then(|h| h.last.clone()),
                id: hook.id,
                address,
                template: hook.template,
            });
        }
        let same = |w: &&Watch| w.on && w.area == wanted.area;
        let watch = Watch {
            id: id.to_string(),
            name: name.to_string(),
            since: old.as_ref().filter(same).map_or(now, |w| w.since),
            area: wanted.area,
            min_mag: wanted.min_mag,
            on: wanted.on,
            hooks,
        };
        if !watch.on {
            self.tasks.retain(|t| t.watch != id);
        }
        match self.watches.iter_mut().find(|w| w.id == id) {
            Some(place) => *place = watch,
            None => self.watches.push(watch),
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) {
        self.watches.retain(|w| w.id != id);
        self.told.retain(|t| t.watch != id);
        self.tasks.retain(|t| t.watch != id);
    }

    /// Compares the recent quakes with the alerts and notes what to send. It can be given the same quakes again and
    /// again, so nothing is lost when a poll was missed. True when there is something new to send.
    /// `warned`: what BMKG says about the tsunami of a quake.
    pub fn look<'q>(
        &mut self,
        quakes: impl IntoIterator<Item = &'q Quake>,
        warned: impl Fn(&Quake) -> Option<Warned>,
        now: Ms,
    ) -> bool {
        self.told.retain(|t| now - t.at < DAY);
        let mut added = false;
        for quake in quakes {
            let warned = quake.tsunami.as_ref().and_then(|_| warned(quake));
            let ids: BTreeSet<&String> = std::iter::once(&quake.id)
                .chain(&quake.wib_ids)
                .chain(warned.iter().flat_map(|w| &w.ids))
                .collect();
            for watch in self.watches.iter().filter(|w| w.on) {
                // when the list has a quake twice, both can have been told before the warning
                let told = self
                    .told
                    .iter_mut()
                    .filter(|t| t.watch == watch.id && t.ids.iter().any(|id| ids.contains(id)))
                    .max_by_key(|t| t.tsunami);
                let mut unwarned = Vec::new();
                let (event, news) = match told {
                    Some(told) => {
                        let new = ids.iter().filter(|id| !told.ids.contains(id));
                        let new: Vec<String> = new.map(|id| id.to_string()).collect();
                        told.ids.extend(new);
                        if now - quake.time > TSUNAMI_RECENT {
                            continue;
                        }
                        let Some(news) = told.news(quake, warned.as_ref()) else {
                            continue;
                        };
                        // what still waits would come after this, and this says all of it
                        let late = |t: &mut Task| t.watch == watch.id && told.ids.contains(&t.quake);
                        let late = self.tasks.extract_if(.., late);
                        let first = late.filter(|t| t.event == Event::Tsunami && t.news == News::First);
                        unwarned.extend(first.map(|t| t.hook));
                        (Event::Tsunami, news)
                    }
                    None => {
                        let age = now - quake.time;
                        let new = if in_force(quake, warned.as_ref()) {
                            age <= TSUNAMI_RECENT
                        } else {
                            age <= RECENT && quake.first_seen >= watch.since
                        };
                        // one without a magnitude is looked at again when BMKG adds it
                        if !new
                            || quake.mag.is_none_or(|m| m < watch.min_mag)
                            || !watch.area.contains((quake.lat, quake.lon))
                        {
                            continue;
                        }
                        let mut told = Told {
                            watch: watch.id.clone(),
                            ids: ids.iter().map(|id| id.to_string()).collect(),
                            at: now,
                            tsunami: false,
                            step: 0,
                            highest: 0.0,
                            ended: false,
                        };
                        let news = told.news(quake, warned.as_ref());
                        self.told.push(told);
                        news.map_or((Event::Quake, News::First), |news| (Event::Tsunami, news))
                    }
                };
                let id = match &warned {
                    Some(warned) if event == Event::Tsunami => &warned.message.wib_id,
                    _ => &quake.id,
                };
                self.tasks.extend(watch.hooks.iter().map(|hook| Task {
                    watch: watch.id.clone(),
                    hook: hook.id.clone(),
                    quake: id.clone(),
                    event,
                    // "Warning raised" must not be the first that a channel hears of it
                    news: if news != News::Ended && unwarned.contains(&hook.id) {
                        News::First
                    } else {
                        news
                    },
                    tries: 0,
                    at: now,
                }));
                added = true;
            }
        }
        added
    }

    pub fn has_due(&self, now: Ms) -> bool {
        self.tasks.iter().any(|t| t.at <= now)
    }

    /// Tsunamis first, as many quakes can come at once. Takes nothing away: a task leaves when `done` hears how it went.
    pub fn due(&self, now: Ms) -> Vec<Task> {
        let mut due: Vec<&Task> = self.tasks.iter().filter(|t| t.at <= now).collect();
        due.sort_by_key(|t| t.event == Event::Quake);
        due.into_iter().take(PER_ROUND).cloned().collect()
    }

    /// `again`: whether another attempt can help.
    pub fn done(&mut self, task: &Task, sent: Sent, again: bool, now: Ms) {
        if let Some(at) = self.tasks.iter().position(|t| t == task) {
            let mut task = self.tasks.remove(at);
            if let Some(wait) = RETRY.get(task.tries).filter(|_| again && !sent.ok) {
                task.tries += 1;
                task.at = now + wait;
                self.tasks.push(task);
            }
        }
        self.note(&task.watch, &task.hook, sent);
    }

    pub fn note(&mut self, watch: &str, hook: &str, sent: Sent) {
        let watch = self.watches.iter_mut().find(|w| w.id == watch);
        if let Some(hook) = watch.and_then(|w| w.hooks.iter_mut().find(|h| h.id == hook)) {
            hook.last = Some(sent);
        }
    }

    /// For the owner's page. An address holds the key to its channel, so only its host and end are shown.
    pub fn shown(&self) -> Value {
        let hook = |h: &Hook| {
            let host = server(&h.address).map(|(host, _)| host);
            let end = h.address.get(h.address.len().saturating_sub(4)..);
            json!({
                "id": h.id, "template": h.template, "last": h.last,
                "address": format!("{}/…{}", host.unwrap_or_default(), end.unwrap_or_default()),
            })
        };
        self.watches
            .iter()
            .map(|w| {
                json!({
                    "id": w.id, "name": w.name, "area": w.area, "minMag": w.min_mag, "on": w.on,
                    "hooks": w.hooks.iter().map(hook).collect::<Vec<_>>(),
                })
            })
            .collect()
    }
}

pub fn describe(error: &template::Error) -> String {
    match error.line {
        Some(line) => format!("Line {line}: {}", error.why),
        None => error.why.clone(),
    }
}

// ---- the message ----

/// Starting points for the editor. The first is also what is sent when the owner's own message fails.
pub const PRESETS: [(&str, &str); 4] = [
    ("JSON", include_str!("watch/json.txt")),
    ("Discord", include_str!("watch/discord.txt")),
    ("Slack", include_str!("watch/slack.txt")),
    ("Telegram", include_str!("watch/telegram.txt")),
];

/// The message for this address that is known to work.
pub fn standard(address: &str) -> &'static str {
    let host = server(address).map(|(host, _)| host.to_ascii_lowercase());
    let name = match host.unwrap_or_default().as_str() {
        "discord.com" | "discordapp.com" | "ptb.discord.com" | "canary.discord.com" => "Discord",
        "hooks.slack.com" => "Slack",
        _ => "JSON",
    };
    PRESETS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or("{}", |(_, text)| *text)
}

/// "Banda Sea", or the nearest town when BMKG only wrote a sentence in Indonesian.
pub fn place_name(quake: &Quake) -> String {
    let place = quake.place.trim();
    if quake.place_lang == crate::model::PlaceLang::En && !place.is_empty() {
        return place.strip_suffix(", Indonesia").unwrap_or(place).to_string();
    }
    nearest((quake.lat, quake.lon)).map_or_else(|| place.to_string(), |town| format!("Near {}", town.name))
}

pub fn depth_text(depth: Option<f64>) -> String {
    depth.map_or_else(|| "depth unknown".into(), |d| format!("{} km deep", d.round()))
}

/// `22 Dec 2026, 16:30 WIB`
pub fn wib_text(time: Ms) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let iso = iso_text(time + 7 * HOUR);
    let part = |a: usize, b: usize| iso.get(a..b).unwrap_or_default();
    let month = part(5, 7)
        .parse::<usize>()
        .ok()
        .and_then(|m| MONTHS.get(m.wrapping_sub(1)));
    let day = part(8, 10).trim_start_matches('0');
    format!(
        "{day} {} {}, {} WIB",
        month.unwrap_or(&"?"),
        part(0, 4),
        part(11, 16)
    )
}

/// "III Bengkunat, II - III Liwa" as a list.
fn felt(text: Option<&str>) -> Vec<Value> {
    text.unwrap_or_default()
        .split(',')
        .filter_map(|one| {
            let one = one.trim();
            let is_level = |word: &&str| word.chars().all(|c| "IVX-–".contains(c));
            let words: Vec<&str> = one.split_whitespace().collect();
            let split = words.iter().take_while(|w| is_level(w)).count();
            let (level, place) = words.split_at_checked(split)?;
            (!place.is_empty()).then(|| json!({ "level": level.concat(), "place": place.join(" ") }))
        })
        .collect()
}

/// "MAUROLE-ENDE" as "Maurole-Ende", without the country BMKG sometimes adds.
fn gauge_name(name: &str) -> String {
    let mut start = true;
    let place = name.split(',').next().unwrap_or(name).trim();
    let letter = |c: char| {
        let out = if start {
            c.to_ascii_uppercase()
        } else {
            c.to_ascii_lowercase()
        };
        start = !c.is_alphabetic();
        out
    };
    place.chars().map(letter).collect()
}

/// BMKG's headline, cut after a word when it is too long.
fn headline(text: &str) -> String {
    let Some((end, _)) = text.char_indices().nth(MAX_HEADLINE) else {
        return text.into();
    };
    let start = text.get(..end).unwrap_or(text);
    let words = start.rsplit_once(' ').map_or(start, |(words, _)| words);
    format!("{}…", words.trim_end_matches([' ', ',']))
}

/// What a template sees as `tsunami`.
fn tsunami(quake: &Quake, warned: Option<&Warned>, news: News) -> Option<Value> {
    let message = quake.tsunami.as_ref()?;
    let expected = warned.and_then(|w| EXPECTED.get(w.step().checked_sub(1)?));
    let measured = warned.and_then(Warned::highest);
    Some(json!({
        "news": news.title(),
        "headline": headline(&message.headline),
        "subject": message.subject,
        "expected": expected,
        "measured": measured.map(|g| format!("{:.2} m at {}", g.height, gauge_name(&g.name))),
        "ended": message.ended,
    }))
}

/// Every value a template can use. All names are always there, null when there is nothing.
/// `event`: for a tsunami, what is new and what BMKG says.
pub fn data(
    event: Option<(News, Option<&Warned>)>,
    quake: &Quake,
    name: &str,
    site: &str,
    picture: &str,
) -> Value {
    let town = nearest((quake.lat, quake.lon));
    let maps = format!("https://www.google.com/maps?q={},{}", quake.lat, quake.lon);
    json!({
        "event": if event.is_some() { Event::Tsunami } else { Event::Quake },
        "alert": name,
        "mag": quake.mag.map(|m| (m * 10.0).round() / 10.0),
        "place": place_name(quake),
        "distance": town.as_ref().map(|t| t.text()),
        "town": town.as_ref().map(|t| json!({ "name": t.name, "km": t.km.round(), "direction": t.direction })),
        "time": wib_text(quake.time),
        "time_utc": iso_text(quake.time),
        "depth": quake.depth.map(f64::round),
        "depth_text": depth_text(quake.depth),
        "lat": quake.lat,
        "lon": quake.lon,
        "felt": felt(quake.felt.as_deref()),
        "tsunami": event.and_then(|(news, warned)| tsunami(quake, warned, news)),
        "id": quake.id,
        "url": format!("{site}/quake/{}", quake.id),
        "maps": maps,
        "picture": picture,
    })
}

#[cfg(test)]
mod tests;
