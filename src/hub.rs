//! The one Durable Object: polls BMKG for everyone, keeps the quake list, and tells connected pages.
//!
//! Time is billed only while a handler runs. Sockets hibernate, polling uses alarms instead of timers,
//! and an idle poll that finds nothing new reads one row and writes two.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use futures_util::future::{FutureExt, LocalBoxFuture, Shared, join_all};
use futures_util::stream::{FuturesUnordered, StreamExt};
// `#[durable_object]` expands to unqualified `wasm_bindgen` paths.
use worker::wasm_bindgen;
use worker::{
    DurableObject, Env, Error, Request, Response, Result, State, WebSocket, WebSocketIncomingMessage,
    WebSocketPair, WebSocketRequestResponsePair, durable_object, js_sys, web_sys,
};

use crate::catalog::{AlertSource, Archived, Catalog, Outcome, QuakeSource, is_tsunami, newest_first};
use crate::error::ApiError;
use crate::feeds::{self, AlertRecord, Bad};
use crate::gauges::Gauge;
use crate::history::History;
use crate::limit::{self, MAX_CLIENTS, MAX_HELD, MAX_PER_ADDRESS, client_key};
use crate::model::{
    Alert, Arrivals, ArrivalsState, ChangeKind, Health, HistoryQuake, LiveMessage, Quake, QuakeList,
    SourceState,
};
use crate::route::{self, Route};
use crate::schedule::{ACTIVE_EVERY, Feed, List, Pace, Poller};
use crate::seismographs::World;
use crate::stations::Stations;
use crate::time::{DAY, HOUR, MINUTE, Ms, SECOND, parse_wib_id};
use crate::tsunami::{Message, Prepared, Tsunamis, Warning};
use crate::upstream::{self, Polled};
use crate::watch::{Watchdog, fingerprint};
use crate::{detail, files, gfz, month, picture, respond};

mod lists;
mod watchdog;

/// Stored as strings of at most this many characters: one storage value has a size limit.
const CHUNK: usize = 500_000;
/// Finished details kept in memory, about 15 KB each.
const MAX_DETAILS: usize = 200;
/// Requests to GFZ at the same time, for all users together.
const MAX_GFZ: usize = 4;

const KEY_POLLER: &str = "poller";
const KEY_CATALOG: &str = "catalog";
const KEY_STATIONS: &str = "station-sources";
const KEY_STATIONS_ANSWER: &str = "stations";
const KEY_WORLD: &str = "seismographs";
const KEY_GAUGES: &str = "gauges";
const KEY_HISTORY: &str = "history";
const KEY_HISTORY_ANSWER: &str = "history-answer-2";
/// The first one, with BMKG's own distances. It was never longer than one chunk.
const OLD_HISTORY_ANSWER: [&str; 2] = ["history-answer:0", "history-answer:n"];
const KEY_TSUNAMIS: &str = "tsunamis";
const KEY_TSUNAMIS_ANSWER: &str = "tsunamis-answer";

/// A finished JSON answer that several requests can share.
#[derive(Clone)]
struct Answer {
    body: Rc<str>,
    max_age: u32,
}

impl Answer {
    /// For jobs whose result is only that they ended.
    fn done() -> Self {
        Self {
            body: "".into(),
            max_age: 0,
        }
    }
}

type Job = Shared<LocalBoxFuture<'static, std::result::Result<Answer, ApiError>>>;

struct Kept {
    /// `Quake.updatedAt` of the quake it describes: a revision makes it stale at once.
    version: Ms,
    until: Ms,
    answer: Answer,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct KeptArrivals {
    until: Ms,
    body: String,
}

impl KeptArrivals {
    fn has_times(&self) -> bool {
        #[derive(serde::Deserialize)]
        struct Said {
            state: ArrivalsState,
        }
        serde_json::from_str::<Said>(&self.body).is_ok_and(|said| said.state == ArrivalsState::Found)
    }

    fn answer(self) -> Answer {
        Answer {
            body: self.body.into(),
            max_age: 0,
        }
    }
}

struct Hub {
    state: State,
    poller: RefCell<Option<Poller>>,
    poller_saved: Cell<Ms>,
    catalog: RefCell<Option<Catalog>>,
    /// BMKG's stations: what each source says, and the finished answer.
    stations: RefCell<Option<Stations>>,
    stations_answer: RefCell<Option<Rc<str>>>,
    /// The world's seismographs that are open to all.
    world: RefCell<Option<World>>,
    history: RefCell<Option<History>>,
    /// The finished answer, and what the quake list said about its quakes when it was made.
    history_answer: RefCell<Option<Rc<str>>>,
    history_known: RefCell<Option<BTreeMap<String, HistoryQuake>>>,
    tsunamis: RefCell<Option<Tsunamis>>,
    tsunamis_answer: RefCell<Option<Rc<Prepared>>>,
    /// The world's tide gauges that are open to all. Loaded with the tsunamis.
    gauges: RefCell<Vec<Gauge>>,
    details: RefCell<HashMap<String, Kept>>,
    /// Work in progress by name, so that a thousand readers of one quake cause one round of requests.
    jobs: RefCell<HashMap<String, Job>>,
    /// The state clients were last told.
    told: Cell<Option<SourceState>>,
    watchdog: RefCell<Option<Watchdog>>,
    /// Whether this poll sends new messages. Then none is edited.
    sending: Cell<bool>,
    /// The hour, and how many pictures readers caused to be uploaded in it.
    uploads: Cell<(Ms, u32)>,
    drawn: RefCell<watchdog::Drawn>,
    /// Addresses of the website and of this API, for messages.
    site: String,
    api: String,
}

#[durable_object]
pub struct QuakeHub {
    hub: Rc<Hub>,
}

impl DurableObject for QuakeHub {
    fn new(state: State, env: Env) -> Self {
        let address = |name: &str| env.var(name).map(|v| v.to_string()).unwrap_or_default();
        // answered by the runtime without waking this object
        if let Ok(pair) = WebSocketRequestResponsePair::new("ping", "pong") {
            state.set_websocket_auto_response(&pair);
        }
        Self {
            hub: Rc::new(Hub {
                state,
                poller: RefCell::default(),
                poller_saved: Cell::new(0),
                catalog: RefCell::default(),
                stations: RefCell::default(),
                stations_answer: RefCell::default(),
                world: RefCell::default(),
                history: RefCell::default(),
                history_answer: RefCell::default(),
                history_known: RefCell::default(),
                tsunamis: RefCell::default(),
                tsunamis_answer: RefCell::default(),
                gauges: RefCell::default(),
                details: RefCell::default(),
                jobs: RefCell::default(),
                told: Cell::new(None),
                watchdog: RefCell::default(),
                sending: Cell::default(),
                uploads: Cell::default(),
                drawn: RefCell::default(),
                site: address("SITE_URL"),
                api: address("API_URL"),
            }),
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let url = req.url()?;
        let route = match route::parse(url.path(), url.query()) {
            Ok(route) => route,
            Err(error) => return respond::error(error),
        };
        self.hub.keep_polling().await?;
        let known = req.headers().get("If-None-Match")?;
        let answer = match route {
            Route::Live => return self.hub.connect(&req).await,
            Route::Picture(id) => return self.hub.picture(&id).await,
            Route::Watchdog | Route::WatchPreview | Route::Watch(_) | Route::WatchTest(_) => {
                return self.hub.owner(route, &mut req).await;
            }
            Route::Quakes { hours, min_mag } => self.hub.list(hours, min_mag).await,
            Route::Quake(id) => self.hub.detail(&id).await,
            Route::Arrivals(id) => self.hub.arrivals(&id).await,
            Route::Stations => {
                return match self.hub.station_list().await {
                    Ok(body) => respond::json_if_changed(&body, fingerprint(&body), known.as_deref()),
                    Err(error) => respond::error(error),
                };
            }
            Route::StationHistory => self.hub.station_history().await,
            Route::Tsunamis => {
                return match self.hub.tsunami_list().await {
                    Ok(answer) => respond::json_if_changed(&answer.body, answer.made, known.as_deref()),
                    Err(error) => respond::error(error),
                };
            }
            Route::Health => self.hub.health().await,
        };
        match answer {
            Ok(answer) => respond::json(&answer.body, answer.max_age),
            Err(error) => respond::error(error),
        }
    }

    async fn alarm(&self) -> Result<Response> {
        // the next poll is booked before this one runs, so no failure here can stop the polling
        if let Err(why) = self.hub.load_watchdog().await {
            worker::console_error!("watchdog: {why}");
        }
        let next = self.hub.pace().every();
        self.hub.state.storage().set_alarm(next).await?;
        self.hub.sending.set(false);
        self.hub.send_due();
        let _ = self.hub.poll_once().await;
        // not before the poll, which may just have brought a revision
        self.hub.edit_due();
        if self.hub.with_poller(|p| p.lists_at) <= crate::now() {
            // not awaited: a slow station list must not hold up the next poll
            let hub = Rc::clone(&self.hub);
            drop(
                self.hub
                    .start("lists".into(), async move { hub.look_for_lists().await }),
            );
        }
        if let Err(why) = self.hub.look_elsewhere().await {
            worker::console_error!("lists: {why}");
        }
        Response::empty()
    }

    /// Only "ping" is allowed, and the runtime answers that. Anything else ends the connection.
    async fn websocket_message(&self, ws: WebSocket, _: WebSocketIncomingMessage) -> Result<()> {
        ws.close(Some(1008), Some("only ping allowed"))
    }

    async fn websocket_close(&self, ws: WebSocket, _: usize, _: String, _: bool) -> Result<()> {
        // completes the closing handshake; it may be complete already
        let _ = ws.close(None, None::<&str>);
        Ok(())
    }

    async fn websocket_error(&self, _: WebSocket, _: Error) -> Result<()> {
        Ok(())
    }
}

impl Hub {
    fn is_active(&self) -> bool {
        !self.state.get_websockets().is_empty()
    }

    fn pace(&self) -> Pace {
        if self.is_active() {
            Pace::Active
        } else if self.with_watchdog(|w| w.watches()) {
            Pace::Watch
        } else {
            Pace::Idle
        }
    }

    async fn keep_polling(&self) -> Result<()> {
        if self.state.storage().get_alarm().await?.is_none() {
            self.state.storage().set_alarm(ACTIVE_EVERY).await?;
        }
        Ok(())
    }

    // ---- polling ----

    /// Runs `work` under `name`, or joins the run already in progress. It finishes even if every
    /// request that wanted it goes away.
    fn start(
        self: &Rc<Self>,
        name: String,
        work: impl Future<Output = std::result::Result<Answer, ApiError>> + 'static,
    ) -> Job {
        let running = self.jobs.borrow().get(&name).cloned();
        match running {
            Some(job) => job,
            None => {
                let hub = Rc::clone(self);
                let key = name.clone();
                let job = async move {
                    let out = work.await;
                    hub.jobs.borrow_mut().remove(&key);
                    out
                }
                .boxed_local()
                .shared();
                self.jobs.borrow_mut().insert(name, job.clone());
                self.state.wait_until(job.clone().map(|_| ()));
                job
            }
        }
    }

    async fn poll_once(self: &Rc<Self>) -> std::result::Result<Answer, ApiError> {
        let hub = Rc::clone(self);
        self.start("poll".into(), async move {
            hub.poll().await.map_err(|why| {
                worker::console_error!("poll: {why}");
                ApiError::Internal
            })?;
            Ok(Answer::done())
        })
        .await
    }

    async fn poll(self: &Rc<Self>) -> Result<()> {
        self.load_poller().await?;
        let started = crate::now();
        let pace = self.pace();
        let due = self.with_poller(|p| p.take_due(started, pace));
        let mut answers: FuturesUnordered<_> = due
            .into_iter()
            .map(|(feed, etag)| async move {
                (
                    feed,
                    upstream::poll(feed.file(), etag.as_deref(), feed.timeout()).await,
                )
            })
            .collect();
        let mut changed = false;
        // each file is used as soon as it arrives: a slow large file must not hold up a new quake
        while let Some((feed, answer)) = answers.next().await {
            match answer {
                Ok(Polled::Unchanged) => self.with_poller(|p| p.answered(feed, crate::now())),
                Ok(Polled::New { body, etag, version }) => match self.receive(feed, &body, version).await {
                    Ok(Ok(())) => {
                        changed = true;
                        self.with_poller(|p| {
                            p.answered(feed, crate::now());
                            if version >= p.version(feed) {
                                p.used(feed, etag, version);
                            }
                        });
                    }
                    Ok(Err(bad)) => worker::console_warn!("{}: {bad:?}, {} bytes", feed.file(), body.len()),
                    // the quakes that are still on their way go on without it, and it stays unread
                    Err(why) if feed == Feed::Stations => worker::console_error!("{}: {why}", feed.file()),
                    Err(why) => return Err(why),
                },
                Err(why) => worker::console_warn!("{}: {why}", feed.file()),
            }
        }

        let now = crate::now();
        let source = self.with_poller(|p| p.status(now));
        if self
            .told
            .replace(Some(source.state))
            .is_some_and(|told| told != source.state)
        {
            self.broadcast(&LiveMessage::Status { source });
        }
        // while pages are connected this object stays in memory, so saving once a minute is enough
        if changed || pace != Pace::Active || now - self.poller_saved.get() >= MINUTE {
            self.save_poller().await?;
        }
        Ok(())
    }

    /// Uses one new version of a feed: tell the clients first, then store.
    async fn receive(
        self: &Rc<Self>,
        feed: Feed,
        body: &[u8],
        version: i64,
    ) -> Result<std::result::Result<(), Bad>> {
        if version < self.with_poller(|p| p.version(feed)) {
            return Ok(Ok(())); // an outdated copy; what we have is newer
        }
        if feed == Feed::Stations {
            self.load_stations().await?;
            let renewed = feeds::stations(body)
                .and_then(|list| self.with_stations(|s| s.renew_file(list, version / 1000)));
            if renewed.is_ok() {
                self.save_stations().await?;
                self.prepare_stations().await?;
            }
            return Ok(renewed);
        }
        if feed == Feed::Catalogue {
            return Ok(match feeds::catalogue_ids(body) {
                Ok(ids) => {
                    self.load_history().await?;
                    self.with_history(|h| h.set_catalogue(ids));
                    self.save_history().await?;
                    self.with_poller(|p| p.lists_at = 0);
                    Ok(())
                }
                Err(bad) => Err(bad),
            });
        }
        self.load_catalog().await?;
        if let Err(why) = self.load_tsunamis().await {
            // the quakes go on without it
            worker::console_error!("tsunamis: {why}");
        }
        let now = crate::now();
        let mut warnings: Vec<Message> = Vec::new();
        let outcome = {
            let mut slot = self.catalog.borrow_mut();
            let catalog = slot.get_or_insert_default();
            let quakes = |source, catalog: &mut Catalog| {
                feeds::quake_list(body).map(|list| catalog.add_quakes(source, list, version, now))
            };
            let alerts = |source, catalog: &mut Catalog| {
                feeds::alert_list(body).map(|list| catalog.add_alerts(source, list, version, now))
            };
            let mut with_warnings = |source, list: Vec<(AlertRecord, Warning)>, catalog: &mut Catalog| {
                let mut records = Vec::new();
                for (record, warning) in list {
                    // in the tsunami list a message counts even when its subject is damaged
                    if source == AlertSource::Tsunami || is_tsunami(&record.alert) {
                        warnings.push(Message::new(&record, warning));
                    }
                    records.push(record);
                }
                catalog.add_alerts(source, records, version, now)
            };
            match feed {
                Feed::NewestQuake => quakes(QuakeSource::Newest, catalog),
                Feed::Week => quakes(QuakeSource::Week, catalog),
                Feed::Quarter => quakes(QuakeSource::Quarter, catalog),
                Feed::Tsunami => {
                    feeds::tsunami_list(body).map(|list| with_warnings(AlertSource::Tsunami, list, catalog))
                }
                Feed::Strong => alerts(AlertSource::Strong, catalog),
                Feed::Felt => alerts(AlertSource::Felt, catalog),
                // a tsunami message is here up to 30 s before the list has it
                Feed::NewestAlert => feeds::newest_alert(body)
                    .map(|one| with_warnings(AlertSource::Newest, one.into_iter().collect(), catalog)),
                Feed::Stations | Feed::Catalogue => Ok(Outcome::Nothing),
            }
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(bad) => return Ok(Err(bad)),
        };
        let revised = self
            .tsunamis
            .borrow_mut()
            .as_mut()
            .map_or_else(Vec::new, |t| t.add(warnings, version));
        if outcome == Outcome::Nothing && revised.is_empty() {
            return Ok(Ok(()));
        }
        // before any client hears of it, as they ask for the new list at once
        let new_answer = self.prepare_tsunamis(!revised.is_empty(), now);
        let mut changes = Vec::new();
        match outcome {
            Outcome::Nothing => {}
            Outcome::Refetch => self.broadcast(&self.hello()),
            Outcome::Changes(list) => changes = list,
        }
        for wib_id in &revised {
            if parse_wib_id(wib_id).is_none_or(|sent| now - sent > DAY) {
                continue; // a first fill is no news
            }
            match changes.iter_mut().find(|c| c.quake.wib_ids.contains(wib_id)) {
                Some(c) if c.kind == ChangeKind::New || c.changed.contains(&"tsunami") => {}
                // a repeated message can look the same on the quake and still have other zones
                Some(c) => c.changed.push("tsunami"),
                None => changes.extend(self.with_catalog(|c| c.announce_tsunami(wib_id, now))),
            }
        }
        for c in &changes {
            self.broadcast(&LiveMessage::Quake {
                seq: c.seq,
                kind: c.kind,
                quake: &c.quake,
                changed: &c.changed,
            });
        }
        if let Err(why) = self.watch_over(now).await {
            // the list goes on without it
            worker::console_error!("watchdog: {why}");
        }
        if !revised.is_empty() {
            self.save_tsunamis().await?;
        }
        if new_answer {
            self.save_tsunamis_answer().await?;
        }
        if feed == Feed::Week {
            let old = self.with_catalog(|c| c.prune(now));
            for (ids, archived) in &old {
                let text = serde_json::to_string(archived)?;
                for id in ids {
                    self.state.storage().put(&format!("old:{id}"), &text).await?;
                }
            }
            self.keep_small(old.into_iter().map(|(_, a)| a).collect(), now)
                .await?;
        }
        self.save_catalog().await?;
        if matches!(
            feed,
            Feed::NewestAlert | Feed::Tsunami | Feed::Strong | Feed::Felt
        ) {
            self.with_poller(|p| p.lists_at = 0); // perhaps a new id to look for
        }
        self.prepare_history(false).await?;
        Ok(Ok(()))
    }

    // ---- station history ----

    /// One round: a few station lists, new ones first. Runs beside the polling, never on behalf of a request.
    async fn look_for_lists(&self) -> std::result::Result<Answer, ApiError> {
        if let Err(why) = self.round_of_lists().await {
            worker::console_error!("lists: {why}");
            self.with_poller(|p| p.lists_at = crate::now() + MINUTE);
        }
        Ok(Answer::done())
    }

    async fn round_of_lists(&self) -> Result<()> {
        self.load_catalog().await?;
        self.load_history().await?;
        let alerts = self.with_catalog(|c| c.alert_ids());
        let ids = self.with_history(|h| h.round(&alerts, crate::now()));
        let asked = !ids.is_empty();
        let answers = join_all(ids.into_iter().map(|id| async move {
            let file = upstream::get_with_version(&format!("{id}_rev/stationlist_MMI.txt")).await;
            (id, file)
        }))
        .await;
        let now = crate::now();
        let (mut failed, mut changed) = (false, false);
        for (id, file) in answers {
            match file {
                Ok(Some((body, version))) => match files::station_report(&body) {
                    Some(report) => changed |= self.with_history(|h| h.found(id, version, report, now)),
                    None => {
                        worker::console_warn!("{id}: unreadable station list, {} bytes", body.len());
                        self.with_history(|h| h.absent(id, now));
                    }
                },
                Ok(None) => self.with_history(|h| h.absent(id, now)),
                Err(why) => {
                    worker::console_warn!("{id}: {why}");
                    failed = true;
                }
            }
        }
        if asked {
            self.save_history().await?;
        }
        if changed {
            // a list can also name a new station, or put one right
            self.prepare_stations().await?;
        }
        let next = if failed {
            now + MINUTE
        } else {
            self.with_history(|h| h.next_round(&alerts, now))
        };
        self.with_poller(|p| p.lists_at = next);
        Ok(())
    }

    /// Makes and stores the finished answer when a list came in, or when the quake list now says something else
    /// about one of its quakes: a new id, a revision, a withdrawal.
    async fn prepare_history(&self, new_list: bool) -> Result<()> {
        self.load_history().await?;
        if self.with_history(|h| h.list_ids().is_empty()) {
            return Ok(()); // nothing to say yet, and an empty answer would say "no station ever shook"
        }
        let known = self.listed_history();
        if !new_list && self.history_known.borrow().as_ref() == Some(&known) {
            return Ok(());
        }
        self.load_stations().await?;
        let mut archived = BTreeMap::new();
        for id in self.with_history(|h| h.list_ids()) {
            if !known.contains_key(&id)
                && let Some((quake, _)) = self.archived(&id).await
            {
                archived.insert(id, quake.into());
            }
        }
        // looked up again, as the polling may have gone on meanwhile; no await from here to the result
        let known = self.listed_history();
        archived.extend(known.clone());
        let stations = self.known_stations();
        let answer = self.with_history(|h| h.answer(&archived, &stations, crate::now()));
        let text = serde_json::to_string(&answer)?;
        *self.history_answer.borrow_mut() = Some(text.as_str().into());
        *self.history_known.borrow_mut() = Some(known);
        self.save_chunks(KEY_HISTORY_ANSWER, &text).await?;
        let storage = self.state.storage();
        storage.delete_multiple(OLD_HISTORY_ANSWER.into()).await?;
        Ok(())
    }

    /// The quakes of the history that are in the quake list, by alert id.
    fn listed_history(&self) -> BTreeMap<String, HistoryQuake> {
        let ids = self.with_history(|h| h.list_ids());
        self.with_catalog(|c| {
            ids.into_iter()
                .filter_map(|id| {
                    let quake = c.find(&id)?.0.into();
                    Some((id, quake))
                })
                .collect()
        })
    }

    async fn station_history(self: &Rc<Self>) -> std::result::Result<Answer, ApiError> {
        self.ready().await?;
        let failed = |why: Error| {
            worker::console_error!("storage: {why}");
            ApiError::Internal
        };
        if self.history_answer.borrow().is_none() {
            match self.load_chunks(KEY_HISTORY_ANSWER).await.map_err(failed)? {
                Some(text) => {
                    self.history_answer
                        .borrow_mut()
                        .get_or_insert_with(|| text.into());
                }
                None => self.prepare_history(false).await.map_err(failed)?,
            }
        }
        let body = self.history_answer.borrow().clone().ok_or(ApiError::NoData)?;
        Ok(Answer { body, max_age: 300 })
    }

    // ---- tsunamis ----

    /// Makes the finished answer again when something in it changed. True when it did and must be stored.
    fn prepare_tsunamis(&self, changed: bool, now: Ms) -> bool {
        let quake_id = |wib_id: &str| self.with_catalog(|c| c.id_of(wib_id).cloned());
        let old = self.tsunamis_answer.borrow().clone();
        // quakes with a tsunami message never leave the catalogue, so the archive has none of them
        let new = self
            .tsunamis
            .borrow()
            .as_ref()
            .and_then(|t| t.prepare(old.as_deref(), changed, &self.gauges.borrow(), quake_id, now));
        let made = new.is_some();
        if let Some(answer) = new {
            *self.tsunamis_answer.borrow_mut() = Some(Rc::new(answer));
        }
        made
    }

    async fn tsunami_list(self: &Rc<Self>) -> std::result::Result<Rc<Prepared>, ApiError> {
        self.ready().await?;
        let failed = |why: Error| {
            worker::console_error!("tsunamis: {why}");
            ApiError::Internal
        };
        self.load_tsunamis().await.map_err(failed)?;
        if self.tsunamis_answer.borrow().is_none() {
            self.poll_once().await?;
        }
        let now = crate::now();
        let holds = self
            .tsunamis_answer
            .borrow()
            .as_ref()
            .is_some_and(|a| now < a.until);
        // only when an event ran out of its 24 hours without a closing message
        if !holds && self.prepare_tsunamis(false, now) {
            self.save_tsunamis_answer().await.map_err(failed)?;
        }
        self.tsunamis_answer.borrow().clone().ok_or(ApiError::NoData)
    }

    async fn load_tsunamis(&self) -> Result<()> {
        if self.tsunamis.borrow().is_some() {
            return Ok(());
        }
        let answer = self.load_chunks(KEY_TSUNAMIS_ANSWER).await?;
        let stored = match self.load_chunks(KEY_TSUNAMIS).await? {
            // never replaced by an empty one: older messages may be gone from BMKG by now
            Some(text) => Some(serde_json::from_str(&text)?),
            None => None,
        };
        let gauges = self.load_chunks(KEY_GAUGES).await?;
        if self.tsunamis.borrow().is_some() {
            return Ok(()); // someone else was faster
        }
        if stored.is_none() {
            self.with_poller(|p| p.forget(Feed::Tsunami));
        }
        match gauges.and_then(|text| serde_json::from_str(&text).ok()) {
            Some(gauges) => *self.gauges.borrow_mut() = gauges,
            None => self.with_poller(|p| p.forget_list(List::Gauges, crate::now())),
        }
        let answer = answer.and_then(|text| serde_json::from_str(&text).ok());
        *self.tsunamis_answer.borrow_mut() = answer.map(Rc::new);
        *self.tsunamis.borrow_mut() = Some(stored.unwrap_or_default());
        Ok(())
    }

    async fn save_tsunamis(&self) -> Result<()> {
        let text = serde_json::to_string(&*self.tsunamis.borrow())?;
        self.save_chunks(KEY_TSUNAMIS, &text).await
    }

    async fn save_tsunamis_answer(&self) -> Result<()> {
        let text = serde_json::to_string(&self.tsunamis_answer.borrow().as_deref())?;
        self.save_chunks(KEY_TSUNAMIS_ANSWER, &text).await
    }

    fn hello(&self) -> LiveMessage<'static> {
        let now = crate::now();
        LiveMessage::Hello {
            seq: self.with_catalog(|c| c.seq()),
            server_time: now,
            source: self.with_poller(|p| p.status(now)),
        }
    }

    fn broadcast(&self, message: &LiveMessage) {
        let Ok(text) = serde_json::to_string(message) else {
            return;
        };
        for ws in self.state.get_websockets() {
            // a socket that is just closing refuses; its close event follows
            let _ = ws.send_with_str(&text);
        }
    }

    // ---- live connections ----

    async fn connect(&self, req: &Request) -> Result<Response> {
        self.load_poller().await?;
        self.load_catalog().await?;
        let tag = client_key(req.headers().get("CF-Connecting-IP")?.as_deref());
        // no await between counting and accepting, so a burst cannot pass the caps
        if self.state.get_websockets_with_tag(&tag).len() >= MAX_PER_ADDRESS {
            return respond::error(ApiError::RateLimited);
        }
        let sockets = self.state.get_websockets();
        let clients = sockets.len();
        // last of the checks, as it may close someone else's socket
        if !self.make_room(sockets, &tag) {
            return respond::error(ApiError::LiveFull);
        }
        let pair = WebSocketPair::new()?;
        self.state.accept_websocket_with_tags(&pair.server, &[&tag]);
        pair.server.send_with_str(serde_json::to_string(&self.hello())?)?;
        if clients == 0 {
            // idle until now: poll at once instead of up to 20 s from now
            self.state.storage().set_alarm(0).await?;
        }
        Response::from_websocket(pair.client)
    }

    /// True when a socket tagged `tag` may be accepted. When all places are taken, one of the largest address group
    /// is closed for it, so that a few networks cannot keep everyone else out.
    fn make_room(&self, mut sockets: Vec<WebSocket>, tag: &str) -> bool {
        if sockets.len() < MAX_CLIENTS {
            return true;
        }
        if sockets.len() >= MAX_HELD {
            return false;
        }
        // one closed before has no place any more, and must not be chosen twice
        sockets.retain(|ws| ws.as_ref().ready_state() < web_sys::WebSocket::CLOSING);
        if sockets.len() < MAX_CLIENTS {
            return true;
        }
        let tags: Vec<String> = sockets
            .iter()
            .map(|ws| self.state.get_tags(ws).pop().unwrap_or_default())
            .collect();
        // workerd lists the newest first, which its documentation does not promise
        limit::to_evict(&tags, tag)
            .and_then(|at| sockets.get(at))
            .is_some_and(|ws| ws.close(Some(1013), Some("live feed full")).is_ok())
    }

    // ---- answers ----

    /// Loads what is stored; on the very first request ever, waits for BMKG.
    async fn ready(self: &Rc<Self>) -> std::result::Result<(), ApiError> {
        let failed = |why: Error| {
            worker::console_error!("storage: {why}");
            ApiError::Internal
        };
        self.load_poller().await.map_err(failed)?;
        self.load_catalog().await.map_err(failed)?;
        self.load_stations().await.map_err(failed)?;
        if self.with_catalog(|c| c.is_empty()) {
            self.poll_once().await?;
        }
        if self.with_catalog(|c| c.is_empty()) {
            Err(ApiError::NoData)
        } else {
            Ok(())
        }
    }

    async fn list(self: &Rc<Self>, hours: u32, min_mag: f64) -> std::result::Result<Answer, ApiError> {
        self.ready().await?;
        let now = crate::now();
        let source = self.with_poller(|p| p.status(now));
        let since = now - Ms::from(hours) * HOUR;
        let days = self.stored_days(since, min_mag, now).await?;
        self.with_catalog(|c| {
            let mut quakes = c.list(since, min_mag);
            let older = month::older(&days, &quakes, since, min_mag);
            if !older.is_empty() {
                quakes.extend(&older);
                newest_first(&mut quakes);
            }
            answer(
                &QuakeList {
                    seq: c.seq(),
                    generated_at: now,
                    all_since: c.all_since().map(|t| t.max(now - month::KEEP_SMALL)),
                    quakes,
                    source,
                },
                0,
            )
        })
    }

    /// What a list needs besides the catalogue.
    async fn stored_days(
        &self,
        since: Ms,
        min_mag: f64,
        now: Ms,
    ) -> std::result::Result<Vec<Archived>, ApiError> {
        let mut days = Vec::new();
        for key in month::needed(since, min_mag, now) {
            days.extend(self.load_day(&key).await.map_err(|why| {
                worker::console_error!("{key}: {why}");
                ApiError::Internal
            })?);
        }
        Ok(days)
    }

    /// The quakes of the last days before this one. None when we do not know them all: a few would look like a quiet time.
    async fn days_before(&self, quake: &Quake) -> Vec<Quake> {
        let (now, since) = (crate::now(), quake.time - picture::BEFORE);
        let known = self.with_catalog(|c| c.all_since().map(|t| t.max(now - month::KEEP_SMALL)));
        if known.is_none_or(|known| known > since) {
            return Vec::new();
        }
        let Ok(days) = self.stored_days(since, 0.0, now).await else {
            return Vec::new();
        };
        self.with_catalog(|c| {
            let listed = c.list(since, 0.0);
            let older = month::older(&days, &listed, since, 0.0);
            let all = listed.into_iter().cloned().chain(older);
            all.filter(|q| q.time < quake.time && q.id != quake.id).collect()
        })
    }

    async fn health(self: &Rc<Self>) -> std::result::Result<Answer, ApiError> {
        // a service without data is still a service that can say so
        let _ = self.ready().await;
        let source = self.with_poller(|p| p.status(crate::now()));
        let health = Health {
            ok: source.state == SourceState::Ok,
            source,
            lists: self.with_poller(|p| p.lists()),
            clients: self.state.get_websockets().len(),
            seq: self.with_catalog(|c| c.seq()),
        };
        answer(&health, 0)
    }

    async fn station_list(self: &Rc<Self>) -> std::result::Result<Rc<str>, ApiError> {
        self.ready().await?;
        self.stations_answer.borrow().clone().ok_or(ApiError::NoData)
    }

    async fn find(self: &Rc<Self>, id: &str) -> std::result::Result<(Quake, Vec<Alert>), ApiError> {
        self.ready().await?;
        if let Some(found) = self.with_catalog(|c| c.find(id)) {
            return Ok(found);
        }
        self.archived(id).await.ok_or(ApiError::UnknownQuake)
    }

    async fn archived(&self, id: &str) -> Option<(Quake, Vec<Alert>)> {
        let stored: Option<String> = self
            .state
            .storage()
            .get(&format!("old:{id}"))
            .await
            .unwrap_or_default();
        serde_json::from_str::<Archived>(&stored?).ok()?.restore()
    }

    async fn detail(self: &Rc<Self>, id: &str) -> std::result::Result<Answer, ApiError> {
        let (quake, alerts) = self.find(id).await?;
        let now = crate::now();
        if let Some(kept) = self.details.borrow().get(&quake.id)
            && kept.version == quake.updated_at
            && kept.until > now
        {
            return Ok(kept.answer.clone());
        }
        let hub = Rc::clone(self);
        let name = format!("detail:{}:{}", quake.id, quake.updated_at);
        self.start(name, async move {
            let (id, version, age) = (quake.id.clone(), quake.updated_at, now - quake.time);
            let files = detail::fetch(&quake).await;
            if let Err(why) = hub.load_world().await {
                // the quake goes on without them
                worker::console_error!("seismographs: {why}");
            }
            let around = hub.with_world(|w| w.near(&quake, &hub.known_stations(), crate::now()));
            let detail = detail::assemble(quake, alerts, files, around);
            let keep = detail::keep_for(age, detail.incomplete);
            // a page asks again when it hears of a revision or a withdrawal: then no browser may answer with its own copy
            let answer = answer(&detail, 0)?;
            let mut details = hub.details.borrow_mut();
            if details.len() >= MAX_DETAILS {
                details.retain(|_, kept| kept.until > now);
            }
            if details.len() >= MAX_DETAILS {
                details.clear();
            }
            details.insert(
                id,
                Kept {
                    version,
                    until: now + keep,
                    answer: answer.clone(),
                },
            );
            Ok(answer)
        })
        .await
    }

    async fn arrivals(self: &Rc<Self>, id: &str) -> std::result::Result<Answer, ApiError> {
        let (quake, _) = self.find(id).await?;
        if quake.mag.is_none_or(|m| m < gfz::MIN_MAG) {
            return answer(&Arrivals::empty(ArrivalsState::Skipped), 0);
        }
        let key = format!("arrivals:{}", quake.id);
        let now = crate::now();
        let kept: Option<String> = self.state.storage().get(&key).await.unwrap_or_default();
        let kept = kept.and_then(|text| serde_json::from_str::<KeptArrivals>(&text).ok());
        let before = match kept {
            Some(kept) if kept.until > now => return Ok(kept.answer()),
            kept => kept.filter(KeptArrivals::has_times).map(KeptArrivals::answer),
        };
        // times that GFZ gave once stay while it fails
        let failed = move || match &before {
            Some(times) => Ok(times.clone()),
            None => answer(&Arrivals::empty(ArrivalsState::Error), 0),
        };
        let busy = self
            .jobs
            .borrow()
            .keys()
            .filter(|k| k.starts_with("arrivals:"))
            .count();
        if !gfz_has_room(busy, now - quake.time) && !self.jobs.borrow().contains_key(&key) {
            return failed();
        }
        let hub = Rc::clone(self);
        self.start(key.clone(), async move {
            let found = hub.ask_gfz(&quake).await;
            let age = now - quake.time;
            // GFZ adds and corrects picks mostly in the first hours
            let keep = match found.state {
                ArrivalsState::Error => 20 * SECOND,
                _ if age < HOUR => MINUTE,
                _ if age < DAY => 10 * MINUTE,
                _ if age < 7 * DAY => 6 * HOUR,
                _ => 30 * DAY,
            };
            let answer = match found.state {
                ArrivalsState::Error => failed()?,
                _ => answer(&found, 0)?,
            };
            let kept = KeptArrivals {
                until: crate::now() + keep,
                body: answer.body.to_string(),
            };
            if let Ok(text) = serde_json::to_string(&kept)
                && let Err(why) = hub.state.storage().put(&key, text).await
            {
                worker::console_error!("storage: {why}");
            }
            Ok(answer)
        })
        .await
    }

    async fn ask_gfz(&self, quake: &Quake) -> Arrivals {
        let known = self.known_stations();
        if known.is_empty() {
            return Arrivals::empty(ArrivalsState::Error); // cannot tell which picks are BMKG's
        }
        match upstream::gfz(&gfz::query_url(quake.time, quake.lat, quake.lon)).await {
            Ok(None) => Arrivals::empty(ArrivalsState::None),
            Ok(Some(xml)) => gfz::arrivals(&xml, quake.time, |code| known.iter().any(|s| s.code == code))
                .unwrap_or_else(|| Arrivals::empty(ArrivalsState::Error)),
            Err(why) => {
                worker::console_warn!("gfz: {why}");
                Arrivals::empty(ArrivalsState::Error)
            }
        }
    }

    // ---- memory and storage ----

    fn with_poller<T>(&self, f: impl FnOnce(&mut Poller) -> T) -> T {
        f(self.poller.borrow_mut().get_or_insert_default())
    }

    fn with_catalog<T>(&self, f: impl FnOnce(&mut Catalog) -> T) -> T {
        f(self.catalog.borrow_mut().get_or_insert_default())
    }

    async fn load_poller(&self) -> Result<()> {
        if self.poller.borrow().is_none() {
            let text: Option<String> = self.state.storage().get(KEY_POLLER).await?;
            let stored = text.and_then(|text| serde_json::from_str::<Poller>(&text).ok());
            self.poller
                .borrow_mut()
                .get_or_insert_with(|| stored.unwrap_or_default());
        }
        Ok(())
    }

    async fn save_poller(&self) -> Result<()> {
        let text = self.with_poller(|p| serde_json::to_string(p))?;
        self.state.storage().put(KEY_POLLER, text).await?;
        self.poller_saved.set(crate::now());
        Ok(())
    }

    async fn load_catalog(&self) -> Result<()> {
        if self.catalog.borrow().is_some() {
            return Ok(());
        }
        let text = self.load_chunks(KEY_CATALOG).await?;
        let stored = text.as_deref().and_then(Catalog::from_json);
        if stored.is_none() {
            if text.is_some() {
                worker::console_error!("the stored catalogue is unreadable; starting again");
            }
            // the etags belong to the catalogue: without it, every file is needed again
            self.with_poller(Poller::forget_all);
        }
        self.catalog
            .borrow_mut()
            .get_or_insert_with(|| stored.unwrap_or_default());
        Ok(())
    }

    async fn save_catalog(&self) -> Result<()> {
        let text = self.with_catalog(|c| serde_json::to_string(c))?;
        self.save_chunks(KEY_CATALOG, &text).await
    }

    async fn load_day(&self, key: &str) -> Result<Vec<Archived>> {
        let text: Option<String> = self.state.storage().get(key).await?;
        Ok(text.map_or_else(|| Ok(Vec::new()), |t| serde_json::from_str(&t))?)
    }

    /// Adds quakes that left the live list to their stored days. A new day is the moment to drop the last ones.
    async fn keep_small(&self, quakes: Vec<Archived>, now: Ms) -> Result<()> {
        for (key, new) in month::by_day(quakes, now) {
            let mut day = self.load_day(&key).await?;
            if day.is_empty() {
                self.state.storage().delete_multiple(month::expired(now)).await?;
            }
            day.extend(new);
            self.state
                .storage()
                .put(&key, serde_json::to_string(&day)?)
                .await?;
        }
        Ok(())
    }

    fn with_history<T>(&self, f: impl FnOnce(&mut History) -> T) -> T {
        f(self.history.borrow_mut().get_or_insert_default())
    }

    async fn load_history(&self) -> Result<()> {
        if self.history.borrow().is_none() {
            let text = self.load_chunks(KEY_HISTORY).await?;
            let stored = match text.as_deref().map(serde_json::from_str::<History>) {
                None => History::default(),
                Some(Ok(history)) => history,
                // never replaced by an empty one: older lists may be gone from BMKG by now
                Some(Err(why)) => return Err(why.into()),
            };
            self.history.borrow_mut().get_or_insert(stored);
        }
        Ok(())
    }

    async fn save_history(&self) -> Result<()> {
        let text = self.with_history(|h| serde_json::to_string(h))?;
        self.save_chunks(KEY_HISTORY, &text).await
    }

    async fn load_chunks(&self, key: &str) -> Result<Option<String>> {
        let storage = self.state.storage();
        let Some(chunks) = storage.get::<u32>(&format!("{key}:n")).await? else {
            return Ok(None);
        };
        let mut text = String::new();
        for i in 0..chunks {
            text += &storage
                .get::<String>(&format!("{key}:{i}"))
                .await?
                .unwrap_or_default();
        }
        Ok(Some(text))
    }

    /// All chunks are written together or not at all.
    async fn save_chunks(&self, key: &str, text: &str) -> Result<()> {
        let entries = js_sys::Object::new();
        let mut rest = text;
        let mut n = 0u32;
        while !rest.is_empty() {
            let (chunk, tail) = rest.split_at(rest.floor_char_boundary(CHUNK));
            js_sys::Reflect::set(&entries, &format!("{key}:{n}").into(), &chunk.into())?;
            rest = tail;
            n += 1;
        }
        js_sys::Reflect::set(&entries, &format!("{key}:n").into(), &n.into())?;
        self.state.storage().put_multiple_raw(entries).await
    }
}

/// Whether another GFZ request may start for a quake of this age while `busy` run. Older quakes leave one place
/// free, so that they cannot shut out the one that has just happened.
fn gfz_has_room(busy: usize, age: Ms) -> bool {
    busy < if age < DAY { MAX_GFZ } else { MAX_GFZ - 1 }
}

fn answer(value: &impl serde::Serialize, max_age: u32) -> std::result::Result<Answer, ApiError> {
    match serde_json::to_string(value) {
        Ok(text) => Ok(Answer {
            body: text.into(),
            max_age,
        }),
        Err(why) => {
            worker::console_error!("json: {why}");
            Err(ApiError::Internal)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_times_are_worth_keeping_while_gfz_fails() {
        let kept = |state| KeptArrivals {
            until: 0,
            body: serde_json::to_string(&Arrivals::empty(state)).unwrap(),
        };
        assert!(kept(ArrivalsState::Found).has_times());
        for state in [ArrivalsState::None, ArrivalsState::Skipped, ArrivalsState::Error] {
            assert!(!kept(state).has_times(), "{state:?}");
        }
    }

    #[test]
    fn one_gfz_place_stays_for_recent_quakes() {
        assert!(gfz_has_room(2, 30 * DAY) && !gfz_has_room(3, 30 * DAY));
        assert!(!gfz_has_room(3, DAY));
        assert!(gfz_has_room(3, HOUR) && !gfz_has_room(4, HOUR));
    }
}
