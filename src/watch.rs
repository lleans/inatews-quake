//! The owner's area alerts: which quakes they match, what was told, and what still has to be sent. No I/O.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::catalog::{Placed, gap_within};
use crate::model::{Quake, Tsunami};
use crate::time::{DAY, HOUR, MINUTE, Ms, SECOND, format as iso_text, iso_opt};
use crate::towns::{km, nearest};
use crate::tsunami::Warned;
use crate::{discord, template};

const MAX_WATCHES: usize = 20;
const MAX_HOOKS: usize = 3;
const MAX_ADDRESS: usize = 500;
const MAX_NAME: usize = 60;
/// BMKG names every gauge in its headline, which can take over 1,000 characters. Telegram refuses a picture's text of
/// more than 1,024, and the rest of ours can take 430.
const MAX_HEADLINE: usize = 500;
/// How far "near" reaches, as on the website.
const NEAR_KM: f64 = 300.0;
/// BMKG's first magnitude of a quake is often a little low, and a better one can take a quarter of an hour: 2.73 became
/// 3.0, 2.68 became 2.9. So the first one counts from this much below an alert's minimum. From M3.5 that tells 93
/// instead of 86 of 100 quakes at first sight. The price is about 15 more messages a week, if the area is all of
/// Indonesia (172 without it). With 0.2 it would be 37.
pub const EARLY: f64 = 0.1;
/// BMKG's list can have a quake under two ids that nothing joins, as bmg2026ysyi and bmg2026ysyh, 0.1 s and 1 km apart.
/// The next closest entries of that week, 22 s apart, were two quakes. Within this time and distance (km) it is one.
const TWICE: (Ms, f64) = (10 * SECOND, 50.0);
/// Unless it is this much stronger than what was told: that is news, whatever it is.
const STRONGER: f64 = 1.0;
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
/// A message at Discord follows BMKG's revisions for so long after the quake. Many come on the next day: of the quakes in
/// BMKG's list that were 6 to 12 hours old, 42 % got another magnitude later, 10 % of those a day old, and 1 % after two.
pub const EDIT_FOR: Ms = 2 * DAY;
/// And at most this often: at first the values can change every few seconds.
const EDIT_EVERY: Ms = MINUTE;
/// Edits in one run. Each takes up to three requests: it may need a new picture.
const EDITS: usize = 4;
/// Messages that are followed at the same time, the last ones. They are stored, and what is stored must stay small.
const MAX_POSTS: usize = 100;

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
    /// In km. None: any depth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<f64>,
    pub on: bool,
    pub hooks: Vec<Hook>,
    /// Quakes first seen before this are no news to it: it was made, moved or switched on then. A warning in force is.
    since: Ms,
}

impl Watch {
    /// Whether the quake is strong enough. One without a magnitude is looked at again when BMKG adds it.
    fn takes(&self, quake: &Quake) -> bool {
        // and a hair more, as 4.2 - 0.1 is a little over 4.1 for a computer
        let below = if quake.revised { 0.0 } else { EARLY + 1e-9 };
        quake.mag.is_some_and(|m| m >= self.min_mag - below)
    }

    /// Whether the quake is shallow enough. One without a depth counts, as it could be shallow.
    fn reaches(&self, quake: &Quake) -> bool {
        self.max_depth
            .is_none_or(|max| quake.depth.is_none_or(|depth| depth <= max))
    }
}

/// What the owner sends to make or change an alert.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Wanted {
    name: String,
    area: Area,
    min_mag: f64,
    max_depth: Option<f64>,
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

/// A message about a quake at Discord, which can be edited.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Post {
    hook: String,
    /// Discord's.
    id: String,
    /// What it says, as `says` gives it.
    says: u64,
    /// The quake's `stamp` when the two were last compared.
    seen: i64,
    /// Not to be edited before this.
    at: Ms,
    tries: usize,
}

/// BMKG's three classes. Its levels Waspada, Siaga and Awas mean these heights.
pub const EXPECTED: [&str; 3] = ["under 0.5 m", "0.5\u{2013}3 m", "over 3 m"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Told {
    watch: String,
    /// All ids of the quake and of its tsunami: BMKG lists one under several, and they arrive one after the other.
    ids: Vec<String>,
    /// Time and place by BMKG's latest word, and the magnitude as it was told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    struck: Option<((Ms, f64, f64), f64)>,
    at: Ms,
    tsunami: bool,
    /// What the tsunami messages said so far: BMKG's level, the highest measurement, and that it is over.
    #[serde(default)]
    step: usize,
    #[serde(default)]
    highest: f64,
    #[serde(default)]
    ended: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    posts: Vec<Post>,
}

/// Whether BMKG's warning is there and has not ended. The message that ends it can be at another entry of the quake.
fn in_force(quake: &Quake, warned: Option<&Warned>) -> bool {
    let ended = |t: &Tsunami| warned.map_or(t.ended, |w| w.ended);
    quake.tsunami.as_ref().is_some_and(|t| !ended(t))
}

impl Told {
    fn is_about(&self, quake: &Quake) -> bool {
        let named = |id: &String| *id == quake.id || quake.wib_ids.contains(id);
        self.ids.iter().any(named)
    }

    /// Whether it must be the quake that was told, although no id says so. One without a magnitude is looked at again
    /// when BMKG adds it.
    fn is_twice(&self, quake: &Quake) -> bool {
        self.struck.is_some_and(|(place, mag)| {
            // a hair less, as 8.2 - 7.2 is a little under 1 for a computer
            quake.mag.is_some_and(|m| m - mag < STRONGER - 1e-9)
                && gap_within(&place, quake, TWICE.0, TWICE.1).is_some()
        })
    }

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

/// A message at Discord that no longer says what BMKG says.
pub struct Edit {
    watch: String,
    /// The alert's, as is its name: the owner may have changed both since the message was sent.
    pub hook: Hook,
    pub name: String,
    pub quake: Quake,
    /// Discord's id of the message.
    pub id: String,
    /// What it says after this, and the quake's `stamp` then.
    says: u64,
    seen: i64,
}

/// Whether what failed with this status can work later. None: there was no answer.
pub fn may_pass(status: Option<u16>) -> bool {
    matches!(status, None | Some(408 | 425 | 429 | 500..))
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
pub fn server(address: &str) -> Option<(&str, Option<&str>)> {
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
            return Err(format!("Limit of {MAX_WATCHES} alerts reached."));
        }
        let name = wanted.name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(format!("Name required, up to {MAX_NAME} characters."));
        }
        if !wanted.area.usable() {
            return Err("Invalid area.".into());
        }
        if !(0.0..=10.0).contains(&wanted.min_mag) {
            return Err("Magnitude must be 0 to 10.".into());
        }
        if wanted.max_depth.is_some_and(|d| !(1.0..=1000.0).contains(&d)) {
            return Err("Maximum depth must be 1 to 1000 km.".into());
        }
        if !(1..=MAX_HOOKS).contains(&wanted.hooks.len()) {
            return Err(format!("1 to {MAX_HOOKS} webhooks required."));
        }
        let mut hooks: Vec<Hook> = Vec::new();
        for (i, hook) in wanted.hooks.into_iter().enumerate() {
            let n = i + 1;
            if !is_id(&hook.id) || hooks.iter().any(|h| h.id == hook.id) {
                return Err(format!("Webhook {n}: invalid id."));
            }
            let before = old
                .as_ref()
                .and_then(|w| w.hooks.iter().find(|h| h.id == hook.id));
            let address = match (hook.address, before) {
                (Some(new), _) if is_address(new.trim()) => new.trim().to_string(),
                (None, Some(before)) => before.address.clone(),
                _ => {
                    return Err(format!("Webhook {n}: complete https:// address required."));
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
            max_depth: wanted.max_depth,
            on: wanted.on,
            hooks,
        };
        if !watch.on {
            self.tasks.retain(|t| t.watch != id);
        }
        // at another address is another channel: what the old one got stays as it is
        let address =
            |watch: &Watch, id: &str| Some(watch.hooks.iter().find(|h| h.id == id)?.address.clone());
        for told in self.told.iter_mut().filter(|t| t.watch == id) {
            let was = |post: &Post| address(old.as_ref()?, &post.hook);
            told.posts.retain(|post| was(post) == address(&watch, &post.hook));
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
        let keep = |t: &Told| if t.posts.is_empty() { DAY } else { EDIT_FOR };
        self.told.retain(|t| now - t.at < keep(t));
        let mut added = false;
        for quake in quakes {
            let warned = quake.tsunami.as_ref().and_then(|_| warned(quake));
            let ids: BTreeSet<&String> = std::iter::once(&quake.id)
                .chain(&quake.wib_ids)
                .chain(warned.iter().flat_map(|w| &w.ids))
                .collect();
            for watch in self.watches.iter().filter(|w| w.on) {
                let named = |t: &Told| t.ids.iter().any(|id| ids.contains(id));
                // when the list has a quake twice, both can have been told before the warning
                let told = self
                    .told
                    .iter_mut()
                    .filter(|t| t.watch == watch.id && (named(t) || t.is_twice(quake)))
                    .max_by_key(|t| (named(t), t.tsunami));
                let mut unwarned = Vec::new();
                let (event, news) = match told {
                    Some(told) => {
                        let new = ids.iter().filter(|id| !told.ids.contains(id));
                        let new: Vec<String> = new.map(|id| id.to_string()).collect();
                        told.ids.extend(new);
                        if let Some((place, _)) = &mut told.struck {
                            *place = quake.at();
                        }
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
                        // a warning in force is told at any depth
                        let new = if in_force(quake, warned.as_ref()) {
                            age <= TSUNAMI_RECENT
                        } else {
                            age <= RECENT && quake.first_seen >= watch.since && watch.reaches(quake)
                        };
                        if !new || !watch.takes(quake) || !watch.area.contains((quake.lat, quake.lon)) {
                            continue;
                        }
                        let mut told = Told {
                            watch: watch.id.clone(),
                            ids: ids.iter().map(|id| id.to_string()).collect(),
                            struck: quake.mag.map(|mag| (quake.at(), mag)),
                            at: now,
                            tsunami: false,
                            step: 0,
                            highest: 0.0,
                            ended: false,
                            posts: Vec::new(),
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

    /// Notes the message that Discord made of a task about a quake, so that it can follow BMKG's revisions. `address` is
    /// where it went; `says` and `seen` belong to the quake as the message has it.
    pub fn posted(&mut self, task: &Task, address: &str, id: String, says: u64, seen: Ms, now: Ms) {
        let watch = self.get(&task.watch);
        let hook = watch.and_then(|w| w.hooks.iter().find(|h| h.id == task.hook));
        // while it was on its way, the owner may have changed the address or removed the alert
        if hook.is_none_or(|h| h.address != address) {
            return;
        }
        let about = |t: &&mut Told| t.watch == task.watch && t.ids.contains(&task.quake);
        if let Some(told) = self.told.iter_mut().find(about) {
            told.posts.push(Post {
                hook: task.hook.clone(),
                id,
                says,
                seen,
                at: now + EDIT_EVERY,
                tries: 0,
            });
        }
        if self.told.iter().map(|t| t.posts.len()).sum::<usize>() > MAX_POSTS
            && let Some(oldest) = self.told.iter_mut().find(|t| !t.posts.is_empty())
        {
            oldest.posts.remove(0);
        }
    }

    /// Whether there are messages that BMKG could overtake.
    pub fn follows(&self, now: Ms) -> bool {
        self.told
            .iter()
            .any(|t| !t.posts.is_empty() && now - t.at < EDIT_FOR)
    }

    /// The messages that BMKG has overtaken, the newest first and as many as fit in one run. It can be called again and
    /// again: they are compared only when BMKG has changed their quake or its list of stations. `listed` gives the
    /// version of that list.
    pub fn outdated(
        &mut self,
        quakes: &[&Quake],
        listed: impl Fn(&Quake) -> Option<i64>,
        site: &str,
        now: Ms,
    ) -> Vec<Edit> {
        let mut edits = Vec::new();
        for told in self.told.iter_mut().rev().filter(|t| !t.posts.is_empty()) {
            let watch = self.watches.iter().find(|w| w.on && w.id == told.watch);
            // of a quake that the list has twice for a while, the entry that changed last. When BMKG's alert goes from
            // one to the other, both change at once, and the one that has it now counts
            let about = quakes
                .iter()
                .filter(|q| told.is_about(q))
                .max_by_key(|q| (q.updated_at, q.wib_ids.len()));
            let (Some(watch), Some(&quake)) = (watch, about) else {
                continue;
            };
            // all news of a tsunami is a message of its own, and those are left alone
            if quake.tsunami.is_some() || now - quake.time > EDIT_FOR {
                continue;
            }
            let listed = listed(quake);
            let seen = stamp(quake, listed);
            let changed = |post: &&mut Post| post.at <= now && post.seen != seen;
            for post in told.posts.iter_mut().filter(changed) {
                let Some(hook) = watch.hooks.iter().find(|h| h.id == post.hook) else {
                    continue;
                };
                let says = says(hook, quake, &watch.name, site, listed);
                if says == post.says {
                    (post.seen, post.tries) = (seen, 0);
                } else if edits.len() < EDITS {
                    edits.push(Edit {
                        watch: watch.id.clone(),
                        hook: hook.clone(),
                        name: watch.name.clone(),
                        quake: quake.clone(),
                        id: post.id.clone(),
                        says,
                        seen,
                    });
                }
            }
        }
        edits
    }

    /// How an edit went. A refusal is final: most often the owner has deleted the message. One that failed is tried
    /// again after the same waits as a new message, and then every hour for as long as the message is followed: Discord
    /// allows few edits of a message that is older than an hour, and only says "try again later".
    pub fn edited(&mut self, edit: &Edit, status: Option<u16>, now: Ms) {
        for told in self.told.iter_mut().filter(|t| t.watch == edit.watch) {
            told.posts.retain_mut(|post| {
                if post.id != edit.id {
                    return true;
                }
                if may_pass(status) {
                    let wait = RETRY.get(post.tries).unwrap_or(&HOUR);
                    (post.tries, post.at) = (post.tries + 1, now + wait);
                    return true;
                }
                (post.says, post.seen) = (edit.says, edit.seen);
                (post.tries, post.at) = (0, now + EDIT_EVERY);
                status.is_some_and(|s| (200..300).contains(&s))
            });
        }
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
                    "id": w.id, "name": w.name, "area": w.area, "minMag": w.min_mag,
                    "maxDepth": w.max_depth, "on": w.on,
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
fn standard(address: &str) -> &'static str {
    let name = match server(address) {
        Some((host, _)) if discord::is_host(host) => "Discord",
        Some((host, _)) if host.eq_ignore_ascii_case("hooks.slack.com") => "Slack",
        _ => "JSON",
    };
    PRESETS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or("{}", |(_, text)| *text)
}

/// The finished message. With a second value it is the standard one, as the owner's own failed for that reason: an alert
/// must not be lost to a typing mistake.
pub fn written(hook: &Hook, data: &Value) -> (String, Option<String>) {
    match template::message(&hook.template, data) {
        Ok(message) => (message, None),
        Err(why) => (
            template::message(standard(&hook.address), data).unwrap_or_else(|_| "{}".into()),
            Some(describe(&why)),
        ),
    }
}

/// A fingerprint of the message about a quake. The address of its picture is another one after every upload. In its
/// place stands what changes the picture alone: the version of BMKG's list of the stations that recorded the quake.
pub fn says(hook: &Hook, quake: &Quake, name: &str, site: &str, listed: Option<i64>) -> u64 {
    let stations = listed.map_or_else(String::new, |version| version.to_string());
    let (message, _) = written(hook, &data(None, quake, name, site, &stations));
    fingerprint(&message)
}

/// FNV-1a. Rust's own may change with its version, and these are stored.
pub fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Another number whenever BMKG has changed the quake or its list of stations, as both only grow.
pub fn stamp(quake: &Quake, listed: Option<i64>) -> i64 {
    quake.updated_at + listed.unwrap_or_default()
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
