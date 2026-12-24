//! The owner's area alerts: storage, sending and the picture. The rules are in `watch.rs`.

use std::rc::Rc;
use std::time::Duration;

use futures_util::future::{Either, join_all, select};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker::{Delay, Method, Request, Response, Result};

use super::{Answer, Hub, Job};
use crate::error::ApiError;
use crate::model::{Quake, StationList, Tsunami};
use crate::route::Route;
use crate::template;
use crate::time::{DAY, HOUR, Ms, SECOND};
use crate::watch::{self, Event, Hook, PRESETS, Sent, Task, Wanted, Watchdog};
use crate::{picture, respond, upstream};

const KEY: &str = "watchdog";
/// A message does not wait longer than this for its picture.
const PICTURE_WAIT: Ms = 6 * SECOND;
/// Whoever reads a tried tsunami message in a shared channel must not take it for a real one.
const TRIED: &str = "TEST, not a real warning";
/// The host may drop files nobody opened for long, so after this a picture is uploaded again.
const HOSTED_FOR: Ms = 30 * DAY;
/// Uploads that readers can cause. Pictures for messages do not count.
const UPLOADS_PER_HOUR: u32 = 60;
/// Each run may make 50 requests. Two rounds of messages leave room for the polling beside them.
const ROUNDS: usize = 2;
const MAX_BODY: usize = 40_000;

#[derive(Serialize, Deserialize)]
struct Hosted {
    /// What the picture shows. When BMKG revises that, a new one is drawn.
    shows: String,
    address: String,
    at: Ms,
}

#[derive(Deserialize)]
struct Preview {
    template: String,
    /// The alert's, as it will be sent.
    #[serde(default)]
    name: String,
    event: Event,
}

/// Which kind of message a test sends: the same one that the preview of that kind shows.
#[derive(Deserialize)]
struct Trial {
    event: Event,
}

fn shows(quake: &Quake) -> String {
    let depth = quake.depth.map(f64::round);
    format!(
        "{:?} {:.2} {:.2} {depth:?} {} {}",
        quake.mag,
        quake.lat,
        quake.lon,
        quake.time / 60_000,
        quake.place
    )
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

    /// After every change of the list. What is to be sent is stored first, so a restart loses no message.
    pub(super) async fn watch_over(self: &Rc<Self>, now: Ms) -> Result<()> {
        self.load_watchdog().await?;
        if !self.with_watchdog(|w| w.watches()) {
            return Ok(());
        }
        let news = self.with_catalog(|c| self.with_watchdog(|w| w.look(c.list(now - 6 * HOUR, 0.0), now)));
        if news {
            self.save_watchdog().await?;
            self.send_due();
        }
        Ok(())
    }

    /// Runs beside everything else. Called at every poll too, for messages that failed before.
    pub(super) fn send_due(self: &Rc<Self>) {
        if !self.with_watchdog(|w| w.has_due(crate::now())) {
            return;
        }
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
            (Some((name, hook)), Some(quake)) => self.send(&name, &hook, &quake, task.event).await,
            _ => (note(false, "BMKG withdrew the quake".into()), false),
        };
        self.with_watchdog(|w| w.done(task, sent, again, crate::now()));
    }

    /// Sends one message. The second value says whether another attempt can help.
    async fn send(self: &Rc<Self>, name: &str, hook: &Hook, quake: &Quake, event: Event) -> (Sent, bool) {
        let picture = self.picture_soon(quake).await;
        let data = watch::data(event, quake, name, &self.site, &picture);
        let (message, problem) = match template::message(&hook.template, &data) {
            Ok(message) => (message, None),
            // an alert must not be lost to a typing mistake
            Err(why) => (
                template::message(watch::standard(&hook.address), &data).unwrap_or_else(|_| "{}".into()),
                Some(watch::describe(&why)),
            ),
        };
        match upstream::send_message(&hook.address, &message).await {
            Ok(status @ 200..=299) => match problem {
                None => (note(true, format!("status {status}")), false),
                Some(why) => (
                    note(true, format!("sent the standard message, as yours failed: {why}")),
                    false,
                ),
            },
            Ok(status) => (
                note(false, format!("status {status}")),
                matches!(status, 408 | 425 | 429 | 500..),
            ),
            Err(why) => (note(false, why.into()), true),
        }
    }

    // ---- the picture ----

    async fn hosted(&self, quake: &Quake) -> Option<String> {
        let key = format!("picture:{}", quake.id);
        let text: Option<String> = self.state.storage().get(&key).await.unwrap_or_default();
        let hosted: Hosted = serde_json::from_str(&text?).ok()?;
        (hosted.shows == shows(quake) && crate::now() - hosted.at < HOSTED_FOR).then_some(hosted.address)
    }

    async fn drawn(&self, quake: &Quake) -> Option<Vec<u8>> {
        // without the station list, the picture is only without stations
        let _ = self.load_stations().await;
        let stations = self
            .stations
            .borrow()
            .as_deref()
            .and_then(|text| serde_json::from_str::<StationList>(text).ok())
            .map(|list| list.stations)
            .unwrap_or_default();
        picture::draw(quake, &stations)
    }

    /// Draws and uploads once, however many ask. The answer's body is the address.
    fn upload(self: &Rc<Self>, quake: &Quake) -> Job {
        let (hub, quake) = (Rc::clone(self), quake.clone());
        let shows = shows(&quake);
        self.start(format!("picture:{}:{shows}", quake.id), async move {
            let png = hub.drawn(&quake).await.ok_or(ApiError::Internal)?;
            let address = upstream::upload(&quake.id, &png).await.map_err(|why| {
                worker::console_warn!("picture host: {why}");
                ApiError::Internal
            })?;
            let answer = Answer {
                body: address.as_str().into(),
                max_age: 0,
            };
            if let Ok(text) = serde_json::to_string(&Hosted {
                shows,
                address,
                at: crate::now(),
            }) && let Err(why) = hub
                .state
                .storage()
                .put(&format!("picture:{}", quake.id), text)
                .await
            {
                worker::console_error!("storage: {why}");
            }
            Ok(answer)
        })
    }

    async fn uploaded_within(self: &Rc<Self>, quake: &Quake, wait: Ms) -> Option<String> {
        if let Some(address) = self.hosted(quake).await {
            return Some(address);
        }
        let limit = Delay::from(Duration::from_millis(wait.unsigned_abs()));
        match select(self.upload(quake), Box::pin(limit)).await {
            Either::Left((Ok(answer), _)) => Some(answer.body.to_string()),
            _ => None,
        }
    }

    /// The address for a message: at the host when that is quick, else our own, which leads there later.
    async fn picture_soon(self: &Rc<Self>, quake: &Quake) -> String {
        self.uploaded_within(quake, PICTURE_WAIT)
            .await
            .unwrap_or_else(|| self.own_picture(quake))
    }

    fn own_picture(&self, quake: &Quake) -> String {
        format!("{}/v1/quakes/{}/picture.png", self.api, quake.id)
    }

    pub(super) async fn picture(self: &Rc<Self>, id: &str) -> Result<Response> {
        let quake = match self.find(id).await {
            Ok((quake, _)) => quake,
            Err(error) => return respond::error(error),
        };
        if let Some(address) = self.hosted(&quake).await {
            return respond::elsewhere(&address);
        }
        let hour = crate::now() / HOUR;
        let (last, count) = self.uploads.get();
        let count = if last == hour { count } else { 0 };
        if count < UPLOADS_PER_HOUR {
            self.uploads.set((hour, count + 1));
            if let Some(address) = self.uploaded_within(&quake, PICTURE_WAIT).await {
                return respond::elsewhere(&address);
            }
        }
        match self.drawn(&quake).await {
            Some(png) => respond::picture(png),
            None => respond::error(ApiError::Internal),
        }
    }

    // ---- the owner's page. The Worker in front has checked the key. ----

    pub(super) async fn owner(self: &Rc<Self>, route: Route, req: &mut Request) -> Result<Response> {
        if let Err(error) = self.ready().await {
            return respond::error(error);
        }
        self.load_watchdog().await?;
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
                    Ok(()) => self.changed().await,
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
                let (Some(watch), Some(quake)) = (watch, self.example(event)) else {
                    return respond::refused("There is no such alert.");
                };
                join_all(watch.hooks.iter().map(|hook| async {
                    let (sent, _) = self.send(&watch.name, hook, &quake, event).await;
                    self.with_watchdog(|w| w.note(&watch.id, &hook.id, sent));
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
        let answer = json!({
            "alerts": self.with_watchdog(|w| w.shown()),
            "presets": presets,
            "sample": self.sample(Event::Quake, "").await,
        });
        respond::json(&answer.to_string(), 0)
    }

    /// A recent quake to try things with, best one that was felt. The preview and the test both use it.
    fn example(&self, event: Event) -> Option<Quake> {
        let mut quake = self.with_catalog(|c| {
            let recent = c.list(0, 1.0);
            let felt = recent.iter().find(|q| q.felt.is_some());
            felt.or(recent.first()).map(|&q| q.clone())
        })?;
        if event == Event::Tsunami {
            quake.tsunami = Some(Tsunami {
                subject: "PD-1".into(),
                headline: TRIED.into(),
                ended: false,
            });
        }
        Some(quake)
    }

    async fn sample(&self, event: Event, name: &str) -> Value {
        let Some(quake) = self.example(event) else {
            return Value::Null;
        };
        let picture = self
            .hosted(&quake)
            .await
            .unwrap_or_else(|| self.own_picture(&quake));
        let name = if name.is_empty() { "Example" } else { name };
        watch::data(event, &quake, name, &self.site, &picture)
    }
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
