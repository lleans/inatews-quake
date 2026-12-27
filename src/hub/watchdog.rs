//! The owner's area alerts: storage, sending and the picture. The rules are in `watch.rs`.

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::{Either, join, join_all, select};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker::{Delay, Method, Request, Response, Result};

use super::{Answer, Hub, Job};
use crate::error::ApiError;
use crate::history::Shaken;
use crate::model::{Quake, Station, Tsunami, TsunamiMessage};
use crate::picture::Wave;
use crate::route::Route;
use crate::template;
use crate::time::{DAY, HOUR, MINUTE, Ms, SECOND};
use crate::travel::Arrival;
use crate::tsunami::Warned;
use crate::upstream::Got;
use crate::watch::{
    self, EARLY, EDIT_FOR, Edit, Event, Hook, News, PRESETS, Sent, TSUNAMI_RECENT, Task, Wanted, Watchdog,
};
use crate::water::Sea;
use crate::{picture, respond, upstream};

const KEY: &str = "watchdog";
/// A message does not wait longer than this for its picture.
const PICTURE_WAIT: Ms = 6 * SECOND;
/// BMKG's map of the height comes up to 10 s after its warning, and it is worth waiting for.
const SEA_WAIT: Ms = 14 * SECOND;
/// While a warning is this young its map may still come: after these waits it is asked for again.
const SEA_YOUNG: Ms = 5 * MINUTE;
const SEA_AGAIN: [Ms; 3] = [3 * SECOND, 4 * SECOND, 5 * SECOND];
/// How many other messages are looked at for a wider map. Each takes two of the 50 requests a run may make.
const BESIDE: usize = 4;
/// Whoever reads a tried tsunami message in a shared channel must not take it for a real one.
const TRIED: &str = "TEST, not a real warning";
/// Pictures kept in memory, about 0.3 MB each.
const MAX_DRAWN: usize = 8;
/// One without BMKG's map is given for so long, while the map may still come.
const EARLY_FOR: Ms = 10 * SECOND;
/// The host may drop files nobody opened for long, so after this a picture is uploaded again.
const HOSTED_FOR: Ms = 30 * DAY;
/// Uploads that readers can cause. Pictures for messages do not count.
const UPLOADS_PER_HOUR: u32 = 60;
/// Each run may make 50 requests. Two rounds of messages leave room for the polling beside them.
const ROUNDS: usize = 2;
/// Three of the longest templates, in letters of three bytes each, and the rest.
const MAX_BODY: usize = 100_000;

#[derive(Serialize, Deserialize)]
struct Hosted {
    /// What the picture shows. When BMKG revises that, a new one is drawn.
    shows: String,
    address: String,
    at: Ms,
}

#[derive(Clone)]
struct Picture {
    /// Of which quake, and what it shows.
    name: String,
    png: Rc<[u8]>,
    /// BMKG's map is not on it, but may still come.
    early: bool,
    at: Ms,
}

/// The pictures drawn last. While their host is down, whoever asks gets them from here instead of having them drawn
/// again.
#[derive(Default)]
pub(super) struct Drawn(VecDeque<Picture>);

impl Drawn {
    fn get(&self, name: &str, now: Ms) -> Option<Picture> {
        let found = self.0.iter().find(|p| p.name == name)?;
        (!found.early || now - found.at < EARLY_FOR).then(|| found.clone())
    }

    fn keep(&mut self, picture: Picture) {
        self.0.retain(|p| p.name != picture.name);
        self.0.truncate(MAX_DRAWN - 1);
        self.0.push_front(picture);
    }
}

#[derive(Deserialize)]
struct Preview {
    template: String,
    /// The alert's, as it will be sent.
    #[serde(default)]
    name: String,
    event: Event,
}

/// How sending a message went.
struct Attempt {
    sent: Sent,
    /// Whether another one can help.
    again: bool,
    /// Discord's id of the message.
    id: Option<String>,
}

/// Which kind of message a test sends: the same one that the preview of that kind shows.
#[derive(Deserialize)]
struct Trial {
    event: Event,
}

/// BMKG's own list of the stations that recorded a quake.
#[derive(Clone)]
struct Listed {
    version: i64,
    stations: Vec<Station>,
}

/// What a message and its picture are about.
#[derive(Clone)]
struct Subject {
    quake: Quake,
    /// Once BMKG has published it.
    listed: Option<Listed>,
    /// For a tsunami: what BMKG says about it.
    warned: Option<Warned>,
    test: bool,
}

impl Subject {
    fn shows(&self) -> String {
        let quake = &self.quake;
        let depth = quake.depth.map(f64::round);
        let mut out = format!(
            "{:?} {:.2} {:.2} {depth:?} {} {}",
            quake.mag,
            quake.lat,
            quake.lon,
            quake.time / 60_000,
            quake.place
        );
        if let Some(w) = &self.warned {
            // a message can gain gauges in a later file, and BMKG may put one right
            let gauges = w.message.gauges.iter().map(|g| (g.lat, g.lon, g.height));
            let gauges: Vec<_> = gauges.collect();
            out.push_str(&format!(" {} {} {gauges:?}", w.message.wib_id, w.ended));
        }
        if quake.tsunami.is_some() {
            out.push_str(&format!(
                " {} {:?} with arrival times",
                self.title(),
                self.number()
            ));
        } else {
            out.push_str(" and 3 days before");
        }
        match &self.listed {
            Some(list) => out.push_str(&format!(", stations {}", list.version)),
            None => out.push_str(", ≈ stations"),
        }
        out
    }

    /// Where its picture is noted. One from a test must not stand for the real one.
    fn key(&self) -> String {
        format!(
            "picture:{}{}",
            self.quake.id,
            if self.test { ":test" } else { "" }
        )
    }

    fn name(&self) -> String {
        format!("{}:{}", self.key(), self.shows())
    }

    /// Where we give the picture ourselves. Its end belongs to what it shows, as a chat may keep what it once fetched.
    fn address(&self, api: &str) -> String {
        let shows = watch::fingerprint(&self.shows());
        format!("{api}/v1/quakes/{}/picture.png?v={shows:x}", self.quake.id)
    }

    fn title(&self) -> &'static str {
        let ended = self.warned.as_ref().is_some_and(|w| w.ended);
        match (self.test, ended) {
            (true, _) => News::Test.title(),
            (false, true) => News::Ended.title(),
            (false, false) => News::First.title(),
        }
    }

    /// "PD-2", from BMKG's "Warning Tsunami PD-2".
    fn number(&self) -> Option<&str> {
        let warned = self.warned.as_ref().map(|w| &w.message.stage);
        let subject = warned.or(self.quake.tsunami.as_ref().map(|t| &t.subject))?;
        subject.split_whitespace().find(|w| w.starts_with("PD-"))
    }

    fn is_young(&self) -> bool {
        let sent = self.warned.as_ref().and_then(|w| w.message.sent_at);
        !self.test && sent.is_some_and(|sent| crate::now() - sent < SEA_YOUNG)
    }
}

async fn wait(time: Ms) {
    Delay::from(Duration::from_millis(time.unsigned_abs())).await;
}

impl Hub {
    /// Before the alerts are loaded, `f` gets an empty stand-in that is thrown away. It must never take the place
    /// of the stored ones, or the next save would wipe them.
    pub(super) fn with_watchdog<T>(&self, f: impl FnOnce(&mut Watchdog) -> T) -> T {
        match self.watchdog.borrow_mut().as_mut() {
            Some(loaded) => f(loaded),
            None => f(&mut Watchdog::default()),
        }
    }

    pub(super) async fn load_watchdog(&self) -> Result<()> {
        if self.watchdog.borrow().is_none() {
            let stored = match self.load_chunks(KEY).await? {
                // never replaced by an empty one: the owner wrote it
                Some(text) => serde_json::from_str(&text)?,
                None => Watchdog::default(),
            };
            self.watchdog.borrow_mut().get_or_insert(stored);
        }
        Ok(())
    }

    async fn save_watchdog(&self) -> Result<()> {
        let Some(text) = self.watchdog.borrow().as_ref().map(serde_json::to_string) else {
            return Ok(());
        };
        self.save_chunks(KEY, &text?).await
    }

    /// After every change of the list or of an alert. What is to be sent is stored first, so a restart loses no message.
    pub(super) async fn watch_over(self: &Rc<Self>, now: Ms) -> Result<()> {
        self.load_watchdog().await?;
        if !self.with_watchdog(|w| w.watches()) {
            return Ok(());
        }
        let warned = |quake: &Quake| self.warned(quake);
        let news = self
            .with_catalog(|c| self.with_watchdog(|w| w.look(c.list(now - TSUNAMI_RECENT, 0.0), warned, now)));
        if news {
            self.save_watchdog().await?;
            self.send_due();
        }
        Ok(())
    }

    fn warned(&self, quake: &Quake) -> Option<Warned> {
        quake.tsunami.as_ref()?;
        self.tsunamis.borrow().as_ref()?.about(&quake.wib_ids)
    }

    fn listed(&self, quake: &Quake) -> Option<Listed> {
        let history = self.history.borrow();
        let (version, report) = history.as_ref()?.list(&quake.wib_ids, quake)?;
        let station = |s: &Shaken| Station {
            code: s.code.clone(),
            name: s.name.clone(),
            lat: s.lat,
            lon: s.lon,
            ..Station::default()
        };
        Some(Listed {
            version,
            stations: report.stations.iter().map(station).collect(),
        })
    }

    async fn subject(&self, quake: Quake) -> Subject {
        // without BMKG's lists, the picture has the stations of our own choice
        if let Err(why) = self.load_history().await {
            worker::console_error!("history: {why}");
        }
        Subject {
            warned: self.warned(&quake),
            listed: self.listed(&quake),
            quake,
            test: false,
        }
    }

    /// Runs beside everything else. Called at every poll too, for messages that failed before.
    pub(super) fn send_due(self: &Rc<Self>) {
        if !self.with_watchdog(|w| w.has_due(crate::now())) {
            return;
        }
        self.sending.set(true);
        let hub = Rc::clone(self);
        drop(self.start("messages".into(), async move {
            for _ in 0..ROUNDS {
                let tasks = hub.with_watchdog(|w| w.due(crate::now()));
                if tasks.is_empty() {
                    break;
                }
                join_all(tasks.iter().map(|task| hub.carry_out(task))).await;
                if let Err(why) = hub.save_watchdog().await {
                    worker::console_error!("watchdog: {why}");
                }
            }
            Ok(Answer::done())
        }));
    }

    async fn carry_out(self: &Rc<Self>, task: &Task) {
        let found = self.with_watchdog(|w| {
            let watch = w.get(&task.watch)?;
            let hook = watch.hooks.iter().find(|h| h.id == task.hook)?;
            Some((watch.name.clone(), hook.clone()))
        });
        let quake = match self.find(&task.quake).await {
            Ok((quake, _)) => Some(quake),
            Err(_) => None, // withdrawn by BMKG, or listed under another id
        };
        let (sent, again) = match (found, quake) {
            (Some((name, hook)), Some(quake)) => {
                let news = (task.event == Event::Tsunami).then_some(task.news);
                let subject = self.subject(quake).await;
                let Attempt { sent, again, id } = self.send(&name, &hook, &subject, news).await;
                // each piece of news about a tsunami stays as it was sent
                if let Some(id) = id.filter(|_| news.is_none()) {
                    let quake = &subject.quake;
                    let listed = subject.listed.as_ref().map(|list| list.version);
                    let says = watch::says(&hook, quake, &name, &self.site, listed);
                    let (to, seen) = (&hook.address, watch::stamp(quake, listed));
                    self.with_watchdog(|w| w.posted(task, to, id, says, seen, crate::now()));
                }
                (sent, again)
            }
            _ => (note(false, "BMKG withdrew the quake".into()), false),
        };
        self.with_watchdog(|w| w.done(task, sent, again, crate::now()));
    }

    async fn send(
        self: &Rc<Self>,
        name: &str,
        hook: &Hook,
        subject: &Subject,
        news: Option<News>,
    ) -> Attempt {
        let picture = self.picture_soon(subject).await;
        let event = news.map(|news| (news, subject.warned.as_ref()));
        let data = watch::data(event, &subject.quake, name, &self.site, &picture);
        let (message, problem) = watch::written(hook, &data);
        match upstream::send_message(&hook.address, &message).await {
            Ok((status @ 200..=299, id)) => Attempt {
                sent: match problem {
                    None => note(true, format!("status {status}")),
                    Some(why) => note(
                        true,
                        format!("standard message sent, custom message invalid: {why}"),
                    ),
                },
                again: false,
                id,
            },
            Ok((status, _)) => Attempt {
                sent: note(false, format!("status {status}")),
                again: watch::may_pass(Some(status)),
                id: None,
            },
            Err(why) => Attempt {
                sent: note(false, why.into()),
                again: true,
                id: None,
            },
        }
    }

    // ---- messages that follow BMKG's revisions ----

    /// Beside everything else, and only when this poll sends no new message: those go first, and one run may make only
    /// 50 requests. One after the other, so that a tsunami's message always finds a free connection.
    pub(super) fn edit_due(self: &Rc<Self>) {
        if self.sending.get() || !self.with_watchdog(|w| w.follows(crate::now())) {
            return;
        }
        let hub = Rc::clone(self);
        drop(self.start("edits".into(), async move {
            hub.ready().await?;
            // without BMKG's lists of stations, each message that shows one would seem to be out of date
            if let Err(why) = hub.load_history().await {
                worker::console_error!("history: {why}");
                return Err(ApiError::Internal);
            }
            let now = crate::now();
            let edits = hub.with_catalog(|c| {
                let quakes = c.list(now - EDIT_FOR, 0.0);
                let listed = |quake: &Quake| hub.listed(quake).map(|list| list.version);
                hub.with_watchdog(|w| w.outdated(&quakes, listed, &hub.site, now))
            });
            for edit in &edits {
                if hub.sending.get() {
                    break;
                }
                hub.edit(edit).await;
            }
            if !edits.is_empty()
                && let Err(why) = hub.save_watchdog().await
            {
                worker::console_error!("watchdog: {why}");
            }
            Ok(Answer::done())
        }));
    }

    async fn edit(self: &Rc<Self>, edit: &Edit) {
        let subject = self.subject(edit.quake.clone()).await;
        let picture = self.picture_soon(&subject).await;
        let data = watch::data(None, &edit.quake, &edit.name, &self.site, &picture);
        let (message, _) = watch::written(&edit.hook, &data);
        let answer = upstream::edit_message(&edit.hook.address, &edit.id, &message).await;
        match &answer {
            Ok(200..=299) => {}
            Ok(status) => worker::console_warn!("a message was not edited: status {status}"),
            Err(why) => worker::console_warn!("a message was not edited: {why}"),
        }
        self.with_watchdog(|w| w.edited(edit, answer.ok(), crate::now()));
    }

    // ---- the picture ----

    async fn hosted(&self, subject: &Subject) -> Option<String> {
        let text: Option<String> = self.state.storage().get(&subject.key()).await.unwrap_or_default();
        let hosted: Hosted = serde_json::from_str(&text?).ok()?;
        (hosted.shows == subject.shows() && crate::now() - hosted.at < HOSTED_FOR).then_some(hosted.address)
    }

    /// BMKG's two maps of a message that the height is read from. None when one is not there, or not yet.
    async fn maps(&self, message: &TsunamiMessage) -> Option<(Vec<u8>, Vec<u8>)> {
        let file = |url: &Option<String>| Some(url.as_ref()?.rsplit('/').next()?.to_string());
        let (height, arrival) = (file(&message.maps.height)?, file(&message.maps.arrival)?);
        match join(upstream::get_owned(height), upstream::get_owned(arrival)).await {
            (Got::Found(height), Got::Found(arrival)) => Some((height, arrival)),
            _ => None,
        }
    }

    /// BMKG's map of the height, and whether it may still come.
    async fn sea(&self, subject: &Subject) -> (Option<Sea>, bool) {
        let Some(message) = subject.warned.as_ref().map(|w| &w.message) else {
            return (None, false);
        };
        if message.maps.height.is_none() || message.maps.arrival.is_none() {
            return (None, false);
        }
        let Some((height, arrival)) = self.maps(message).await else {
            return (None, true);
        };
        let beside = self.tsunamis.borrow().as_ref().map(|t| t.beside(&message.wib_id));
        let beside = beside.unwrap_or_default();
        // some maps were drawn around the epicentre of an earlier or later message
        let quake = &subject.quake;
        let mut places = vec![(message.lat, message.lon), (quake.lat, quake.lon)];
        places.extend(beside.iter().map(|m| (m.lat, m.lon)));
        let mut sea = Sea::read(&height, &arrival, &places);
        match &mut sea {
            None => worker::console_warn!("{}: unreadable map of the height", message.wib_id),
            Some(sea) if sea.cut => {
                sea.around = self.wider(&beside, sea, &height, &places).await.map(Box::new)
            }
            Some(_) => {}
        }
        (sea, false)
    }

    /// For a map that is cut off: that of another message about the same tsunami which goes on where it ends.
    async fn wider(
        &self,
        beside: &[TsunamiMessage],
        own: &Sea,
        height: &[u8],
        places: &[(f64, f64)],
    ) -> Option<Sea> {
        for other in beside.iter().take(BESIDE) {
            let Some((wide, arrival)) = self.maps(other).await.filter(|maps| maps.0 != height) else {
                continue;
            };
            if let Some(sea) = Sea::read(&wide, &arrival, places).filter(|sea| sea.continues(own)) {
                return Some(sea);
            }
        }
        None
    }

    fn kept(&self, subject: &Subject) -> Option<Picture> {
        self.drawn.borrow().get(&subject.name(), crate::now())
    }

    /// `comes`: BMKG's map is not there, but may still come.
    async fn draw(&self, subject: &Subject, sea: Option<Sea>, comes: bool) -> Option<Picture> {
        // without the station list, the picture is only without stations
        let _ = self.load_stations().await;
        let known = self.known_stations();
        let ours = subject.listed.is_none();
        let stations = subject.listed.as_ref().map_or(&known, |list| &list.stations);
        let stations = in_place(stations, &known);
        let from = subject.warned.as_ref().filter(|_| sea.is_some());
        let wave = subject.quake.tsunami.as_ref().map(|_| Wave {
            title: subject.title(),
            number: subject.number(),
            sea,
            arrival: from.and_then(|w| Arrival::of(w.message.lat, w.message.lon, w.message.mag?)),
            gauges: subject.warned.as_ref().map_or(&[], |w| &w.message.gauges),
        });
        let before = match wave {
            Some(_) => Vec::new(),
            None => self.days_before(&subject.quake).await,
        };
        let picture = Picture {
            name: subject.name(),
            png: picture::draw(&subject.quake, &before, &stations, ours, wave.as_ref())?.into(),
            early: comes && subject.is_young(),
            at: crate::now(),
        };
        self.drawn.borrow_mut().keep(picture.clone());
        Some(picture)
    }

    /// The picture for its host. It waits for BMKG's map.
    async fn complete(&self, subject: &Subject) -> Option<Picture> {
        if let Some(picture) = self.kept(subject).filter(|p| !p.early) {
            return Some(picture);
        }
        let (mut sea, mut comes) = self.sea(subject).await;
        for time in SEA_AGAIN.into_iter().take_while(|_| subject.is_young()) {
            if !comes {
                break;
            }
            wait(time).await;
            (sea, comes) = self.sea(subject).await;
        }
        self.draw(subject, sea, comes).await
    }

    /// The picture as it can be now, for whoever asks while its host is down. Drawn once, however many ask.
    async fn at_once(self: &Rc<Self>, subject: &Subject) -> Option<Picture> {
        loop {
            if let Some(picture) = self.kept(subject) {
                return Some(picture);
            }
            let (hub, subject) = (Rc::clone(self), subject.clone());
            let drawing = self.start(format!("at once {}", subject.name()), async move {
                let (sea, comes) = hub.sea(&subject).await;
                let picture = hub.draw(&subject, sea, comes).await;
                picture.map(|_| Answer::done()).ok_or(ApiError::Internal)
            });
            drawing.await.ok()?;
        }
    }

    /// Draws and uploads once, however many ask. The answer's body is the address.
    fn upload(self: &Rc<Self>, subject: &Subject) -> Job {
        let (hub, subject) = (Rc::clone(self), subject.clone());
        self.start(subject.name(), async move {
            let picture = hub.complete(&subject).await.ok_or(ApiError::Internal)?;
            let uploaded = upstream::upload(&subject.quake.id, &picture.png).await;
            let address = uploaded.map_err(|why| {
                worker::console_warn!("picture host: {why}");
                ApiError::Internal
            })?;
            let answer = Answer {
                body: address.as_str().into(),
                max_age: 0,
            };
            // one without its map is not noted while the map may still come
            if !picture.early
                && let Ok(text) = serde_json::to_string(&Hosted {
                    shows: subject.shows(),
                    address,
                    at: crate::now(),
                })
                && let Err(why) = hub.state.storage().put(&subject.key(), text).await
            {
                worker::console_error!("storage: {why}");
            }
            Ok(answer)
        })
    }

    async fn uploaded_within(self: &Rc<Self>, subject: &Subject, most: Ms) -> Option<String> {
        if let Some(address) = self.hosted(subject).await {
            return Some(address);
        }
        match select(self.upload(subject), Box::pin(wait(most))).await {
            Either::Left((Ok(answer), _)) => Some(answer.body.to_string()),
            _ => None,
        }
    }

    /// The address for a message: at the host when that is quick, else our own, which leads there later.
    async fn picture_soon(self: &Rc<Self>, subject: &Subject) -> String {
        let most = if subject.warned.is_some() {
            SEA_WAIT
        } else {
            PICTURE_WAIT
        };
        self.uploaded_within(subject, most)
            .await
            .unwrap_or_else(|| subject.address(&self.api))
    }

    pub(super) async fn picture(self: &Rc<Self>, id: &str) -> Result<Response> {
        let quake = match self.find(id).await {
            Ok((quake, _)) => quake,
            Err(error) => return respond::error(error),
        };
        // without them it is a picture of the quake alone
        let _ = self.load_tsunamis().await;
        let subject = self.subject(quake).await;
        if let Some(address) = self.hosted(&subject).await {
            return respond::elsewhere(&address);
        }
        let hour = crate::now() / HOUR;
        let (last, count) = self.uploads.get();
        let count = if last == hour { count } else { 0 };
        if count < UPLOADS_PER_HOUR {
            self.uploads.set((hour, count + 1));
            if let Some(address) = self.uploaded_within(&subject, PICTURE_WAIT).await {
                return respond::elsewhere(&address);
            }
        }
        match self.at_once(&subject).await {
            Some(picture) => respond::picture(&picture.png),
            None => respond::error(ApiError::Internal),
        }
    }

    // ---- the owner's page. The Worker in front has checked the key. ----

    pub(super) async fn owner(self: &Rc<Self>, route: Route, req: &mut Request) -> Result<Response> {
        if let Err(error) = self.ready().await {
            return respond::error(error);
        }
        self.load_watchdog().await?;
        self.load_tsunamis().await?;
        match (route, req.method()) {
            (Route::WatchPreview, _) => {
                let Some(asked) = body::<Preview>(req).await else {
                    return respond::error(ApiError::BadBody);
                };
                let answer =
                    match template::message(&asked.template, &self.sample(asked.event, &asked.name).await) {
                        Ok(message) => json!({ "ok": true, "message": message }),
                        Err(why) => json!({ "ok": false, "line": why.line, "message": why.why }),
                    };
                respond::json(&answer.to_string(), 0)
            }
            (Route::Watch(id), Method::Put) => {
                let Some(wanted) = body::<Wanted>(req).await else {
                    return respond::error(ApiError::BadBody);
                };
                let samples = [
                    self.sample(Event::Quake, "").await,
                    self.sample(Event::Tsunami, "").await,
                ];
                match self.with_watchdog(|w| w.put(&id, wanted, &samples, crate::now())) {
                    Ok(()) => {
                        // a warning in force must not wait for the next change of the list
                        self.watch_over(crate::now()).await?;
                        self.changed().await
                    }
                    Err(why) => respond::refused(&why),
                }
            }
            (Route::Watch(id), _) => {
                self.with_watchdog(|w| w.remove(&id));
                self.changed().await
            }
            (Route::WatchTest(id), _) => {
                let event = body::<Trial>(req).await.map_or(Event::Quake, |t| t.event);
                let watch = self.with_watchdog(|w| w.get(&id).cloned());
                let (Some(watch), Some(subject)) = (watch, self.example(event).await) else {
                    return respond::refused("Alert not found.");
                };
                join_all(watch.hooks.iter().map(|hook| async {
                    let attempt = self.send(&watch.name, hook, &subject, tried(event)).await;
                    self.with_watchdog(|w| w.note(&watch.id, &hook.id, attempt.sent));
                }))
                .await;
                self.changed().await
            }
            _ => self.overview().await,
        }
    }

    async fn changed(self: &Rc<Self>) -> Result<Response> {
        self.save_watchdog().await?;
        self.overview().await
    }

    async fn overview(&self) -> Result<Response> {
        let presets: Vec<Value> = PRESETS
            .iter()
            .map(|(name, text)| json!({ "name": name, "text": text }))
            .collect();
        let mut sample = self.sample(Event::Quake, "").await;
        if let Some(place) = sample.get_mut("tsunami") {
            // for the list of values: a quake alone has none
            let mut wave = self.sample(Event::Tsunami, "").await;
            *place = wave.get_mut("tsunami").map(Value::take).unwrap_or_default();
        }
        let answer = json!({
            "alerts": self.with_watchdog(|w| w.shown()),
            "presets": presets,
            "sample": sample,
            "early": EARLY,
        });
        respond::json(&answer.to_string(), 0)
    }

    /// What to try things with. The preview and the test both use it. A tsunami is BMKG's last real one, long over,
    /// as it was when the warning was new.
    async fn example(&self, event: Event) -> Option<Subject> {
        let tried = |number: &str| Tsunami {
            subject: number.into(),
            headline: TRIED.into(),
            ended: false,
        };
        let last = self.tsunamis.borrow().as_ref().and_then(|t| t.example());
        if event == Event::Tsunami
            && let Some(warned) = last
            && let Some((quake, _)) = self.with_catalog(|c| c.find(&warned.message.wib_id))
        {
            let tsunami = Some(tried(&warned.message.stage));
            return Some(Subject {
                warned: Some(warned),
                test: true,
                ..self.subject(Quake { tsunami, ..quake }).await
            });
        }
        let mut quake = self.with_catalog(|c| {
            let recent = c.list(0, 1.0);
            let felt = recent.iter().find(|q| q.felt.is_some());
            felt.or(recent.first()).map(|&q| q.clone())
        })?;
        quake.tsunami = (event == Event::Tsunami).then(|| tried("PD-1"));
        Some(Subject {
            warned: None,
            test: event == Event::Tsunami,
            ..self.subject(quake).await
        })
    }

    async fn sample(&self, event: Event, name: &str) -> Value {
        let Some(subject) = self.example(event).await else {
            return Value::Null;
        };
        let hosted = self.hosted(&subject).await;
        let picture = hosted.unwrap_or_else(|| subject.address(&self.api));
        let name = if name.is_empty() { "Example" } else { name };
        let event = tried(event).map(|news| (news, subject.warned.as_ref()));
        watch::data(event, &subject.quake, name, &self.site, &picture)
    }
}

/// `stations` without those whose place is doubtful in the list of all that are `known`.
fn in_place(stations: &[Station], known: &[Station]) -> Vec<Station> {
    let doubtful = |s: &&Station| known.iter().any(|k| k.doubtful && k.code == s.code);
    stations.iter().filter(|s| !doubtful(s)).cloned().collect()
}

fn tried(event: Event) -> Option<News> {
    (event == Event::Tsunami).then_some(News::Test)
}

async fn body<T: serde::de::DeserializeOwned>(req: &mut Request) -> Option<T> {
    let bytes = req.bytes().await.ok().filter(|b| b.len() <= MAX_BODY)?;
    serde_json::from_slice(&bytes).ok()
}

fn note(ok: bool, note: String) -> Sent {
    Sent {
        at: Some(crate::now()),
        ok,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{AlertSource, Catalog, QuakeSource};
    use crate::feeds::{quake_list, tsunami_list};
    use crate::template::MAX_TEMPLATE;
    use crate::time::parse_utc;
    use crate::tsunami::{Message, Tsunamis};

    fn picture(name: usize, early: bool, at: Ms) -> Picture {
        Picture {
            name: name.to_string(),
            png: Rc::from([]),
            early,
            at,
        }
    }

    #[test]
    fn an_alert_with_three_of_the_longest_templates_can_be_sent() {
        let hook = json!({ "id": "hook0001", "address": "https://a.example/x", "template": "中".repeat(MAX_TEMPLATE) });
        let area = json!({ "kind": "near", "lat": -8.41, "lon": 121.39 });
        let alert =
            json!({ "name": "Home", "area": area, "minMag": 4, "on": true, "hooks": [hook, hook, hook] });
        assert!(alert.to_string().len() <= MAX_BODY);
    }

    #[test]
    fn a_station_with_a_doubtful_place_is_not_on_the_picture() {
        let station = |code: &str, doubtful| Station {
            code: code.into(),
            name: code.into(),
            doubtful,
            ..Station::default()
        };
        let known = [station("AAI", false), station("RTJN", true)];
        let shown = |list: &[Station]| -> Vec<String> {
            let stations = in_place(list, &known).into_iter();
            stations.map(|s| s.code).collect()
        };
        assert_eq!(shown(&known), ["AAI"]);
        // BMKG's own list of a quake does not say it
        assert_eq!(shown(&[station("RTJN", false), station("NEWI", false)]), ["NEWI"]);
    }

    #[test]
    fn a_picture_without_its_map_is_given_for_a_moment_only() {
        let mut drawn = Drawn::default();
        drawn.keep(picture(1, true, 0));
        assert!(drawn.get("1", EARLY_FOR - 1).is_some_and(|p| p.early));
        assert!(drawn.get("1", EARLY_FOR).is_none());
        drawn.keep(picture(1, false, EARLY_FOR));
        assert!(drawn.get("1", DAY).is_some_and(|p| !p.early));
        assert!(drawn.get("2", 0).is_none());
    }

    #[test]
    fn a_picture_is_drawn_anew_when_bmkg_changes_one_height() {
        let file = include_str!("../../tests/samples/last30tsunamievent.xml");
        let shows = |file: &str| {
            let list = tsunami_list(file.as_bytes()).unwrap();
            let mut catalog = Catalog::default();
            catalog.add_alerts(
                AlertSource::Tsunami,
                list.iter().map(|(r, _)| r.clone()).collect(),
                1,
                0,
            );
            let mut tsunamis = Tsunamis::default();
            tsunamis.add(list.into_iter().map(|(r, w)| Message::new(&r, w)).collect(), 1);
            let (quake, _) = catalog.find("20251010124436").unwrap();
            let warned = tsunamis.about(&quake.wib_ids);
            assert_eq!(warned.as_ref().unwrap().highest().unwrap().height, 0.17);
            Subject {
                quake,
                warned,
                listed: None,
                test: false,
            }
            .shows()
        };
        // Melonguane, which is not the highest
        let changed = file.replace("<height>0.11<", "<height>0.14<");
        assert_eq!(shows(file), shows(file));
        assert_ne!(shows(file), shows(&changed));
    }

    /// BMKG's newest quake in the saved list.
    fn subject(listed: Option<i64>) -> Subject {
        let list = quake_list(include_bytes!("../../tests/samples/lastQL.json")).unwrap();
        let mut catalog = Catalog::default();
        catalog.add_quakes(
            QuakeSource::Newest,
            list,
            1,
            parse_utc("2026-12-23 09:15:00").unwrap(),
        );
        Subject {
            quake: catalog.list(0, 0.0)[0].clone(),
            warned: None,
            listed: listed.map(|version| Listed {
                version,
                stations: Vec::new(),
            }),
            test: false,
        }
    }

    #[test]
    fn a_picture_is_drawn_anew_when_bmkg_names_its_stations() {
        let shows = |listed| subject(listed).shows();
        assert!(shows(None).ends_with("≈ stations"), "{}", shows(None));
        assert!(!shows(Some(1)).contains('≈'), "{}", shows(Some(1)));
        assert_eq!(shows(Some(1)), shows(Some(1)));
        assert_ne!(shows(Some(1)), shows(Some(2)), "BMKG corrected its list");
    }

    #[test]
    fn our_own_address_of_a_picture_is_another_one_when_it_shows_something_else() {
        let address = |subject: &Subject| subject.address("https://api.example");
        let first = subject(None);
        let start = "https://api.example/v1/quakes/bmg2026zbcx/picture.png?v=";
        assert!(address(&first).starts_with(start), "{}", address(&first));
        assert_eq!(address(&first), address(&subject(None)));
        assert_ne!(address(&first), address(&subject(Some(1))));
        let mut revised = subject(None);
        revised.quake.mag = Some(4.4);
        assert_ne!(address(&first), address(&revised));
    }

    #[test]
    fn only_the_last_pictures_stay_in_memory() {
        let mut drawn = Drawn::default();
        for name in (0..=MAX_DRAWN).chain([MAX_DRAWN]) {
            drawn.keep(picture(name, false, 0));
        }
        let kept = |name: usize| drawn.get(&name.to_string(), 0).is_some();
        assert!(!kept(0) && (1..=MAX_DRAWN).all(kept));
    }
}
