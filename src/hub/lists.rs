//! The lists of stations and gauges: BMKG's own, put together from three sources, and those of other services. The
//! others are asked for one at a time, seldom, and beside the polling, so BMKG's news never waits for them. When one
//! fails, or is gone for good, the last good list stays.

use std::rc::Rc;

use worker::Result;

use super::{Answer, Hub, KEY_GAUGES, KEY_STATIONS, KEY_STATIONS_ANSWER, KEY_WORLD};
use crate::feeds::Bad;
use crate::model::{Station, StationList};
use crate::schedule::{Feed, LIST_DAY, List};
use crate::seismographs::World;
use crate::stations::Stations;
use crate::time::Ms;
use crate::upstream::{self, EARTHSCOPE_LIVE, IOC};
use crate::{gauges, seismographs};

const JOB: &str = "list";

/// A list from `url`. An error says whether the service failed, or what it sent.
async fn fetch<T>(url: &str, read: impl FnOnce(&[u8]) -> std::result::Result<T, Bad>) -> Result<T> {
    let body = upstream::list(url).await?;
    read(&body).map_err(|bad| format!("{bad:?}, {} bytes", body.len()).into())
}

fn unusable(bad: Bad) -> worker::Error {
    format!("{bad:?}").into()
}

impl Hub {
    // ---- the lists of others ----

    /// Asks for the list that is due, unless another is on its way.
    pub(super) async fn look_elsewhere(self: &Rc<Self>) -> Result<()> {
        if self.jobs.borrow().contains_key(JOB) {
            return Ok(());
        }
        let Some((list, etag)) = self.with_poller(|p| p.take_list(crate::now())) else {
            return Ok(());
        };
        // stored first: a list that breaks this object is asked for again when that is booked, not at once
        self.save_poller().await?;
        let hub = Rc::clone(self);
        drop(self.start(JOB.into(), async move {
            let renewed = match hub.renew(list, etag).await {
                Ok((etag, next)) => {
                    hub.with_poller(|p| p.listed(list, etag, next, crate::now()));
                    hub.save_poller().await
                }
                Err(why) => Err(why),
            };
            if let Err(why) = renewed {
                worker::console_warn!("{list:?}: {why}");
            }
            Ok(Answer::done())
        }));
        Ok(())
    }

    /// Gets a list and puts it to use. Returns its etag, and when to ask again if not at the usual time.
    async fn renew(&self, list: List, etag: Option<String>) -> Result<(Option<String>, Option<Ms>)> {
        let now = crate::now();
        match list {
            List::Registry => {
                let Some((registry, new_etag)) = upstream::registry(etag.as_deref()).await? else {
                    return Ok((etag, None));
                };
                self.load_stations().await?;
                self.with_stations(|s| s.renew_registry(registry))
                    .map_err(unusable)?;
                self.save_stations().await?;
                self.prepare_stations().await?;
                return Ok((new_etag, None));
            }
            List::Seismographs => {
                let url = |level, format| seismographs::url(level, format, now);
                let stations = fetch(&url("station", "text"), seismographs::stations).await?;
                let networks = fetch(&url("network", "xml"), seismographs::networks).await;
                let seen = fetch(&seismographs::measured_url(now), seismographs::measured).await;
                self.load_world().await?;
                // all at once: stations of which nobody knows yet when they sent data look closed
                self.with_world(|w| w.renew(stations)).map_err(unusable)?;
                let named = networks.map(|networks| self.with_world(|w| w.name(networks)));
                let saw = seen.map(|seen| self.with_world(|w| w.saw(seen, now)));
                self.save_world().await?;
                // the stations are of use without these, but are asked for again sooner
                if let Err(why) = named.and(saw) {
                    worker::console_warn!("{list:?}, but for one part: {why}");
                    return Ok((None, Some(now + LIST_DAY)));
                }
            }
            List::Streams => {
                let url = format!("{EARTHSCOPE_LIVE}/streams?match=_B_H_Z");
                let seen = fetch(&url, seismographs::streams).await?;
                self.load_world().await?;
                self.with_world(|w| w.saw(seen, now));
                self.save_world().await?;
            }
            List::Gauges => {
                let url = |query| format!("{IOC}/service.php?query={query}&showall=all&format=json");
                let places = fetch(&url("stationlist"), gauges::places).await?;
                let sensors = fetch(&url("sensorlist"), gauges::sensors).await?;
                self.load_tsunamis().await?;
                let had = self.gauges.borrow().len();
                let gauges = gauges::join(places, sensors, had).map_err(unusable)?;
                let text = serde_json::to_string(&gauges)?;
                *self.gauges.borrow_mut() = gauges;
                self.save_chunks(KEY_GAUGES, &text).await?;
                if self.prepare_tsunamis(true, now) {
                    self.save_tsunamis_answer().await?;
                }
            }
        }
        Ok((None, None))
    }

    // ---- the world's seismographs ----

    pub(super) fn with_world<T>(&self, f: impl FnOnce(&mut World) -> T) -> T {
        f(self.world.borrow_mut().get_or_insert_default())
    }

    pub(super) async fn load_world(&self) -> Result<()> {
        if self.world.borrow().is_none() {
            let text = self.load_chunks(KEY_WORLD).await?;
            let stored = text.and_then(|text| serde_json::from_str(&text).ok());
            if self.world.borrow().is_none() {
                if stored.is_none() {
                    self.with_poller(|p| p.forget_list(List::Seismographs, crate::now()));
                }
                *self.world.borrow_mut() = Some(stored.unwrap_or_default());
            }
        }
        Ok(())
    }

    async fn save_world(&self) -> Result<()> {
        self.details.borrow_mut().clear();
        let text = self.with_world(|w| serde_json::to_string(w))?;
        self.save_chunks(KEY_WORLD, &text).await
    }

    // ---- BMKG's stations ----

    pub(super) fn with_stations<T>(&self, f: impl FnOnce(&mut Stations) -> T) -> T {
        f(self.stations.borrow_mut().get_or_insert_default())
    }

    pub(super) async fn load_stations(&self) -> Result<()> {
        if self.stations.borrow().is_some() {
            return Ok(());
        }
        let answer: Option<String> = self.state.storage().get(KEY_STATIONS_ANSWER).await?;
        let text = self.load_chunks(KEY_STATIONS).await?;
        if self.stations.borrow().is_some() {
            return Ok(()); // someone else was faster
        }
        let stored = text.and_then(|text| serde_json::from_str(&text).ok());
        if stored.is_none() {
            // an answer from before there were sources had places put right by a table. It holds until BMKG's file is
            // here, but must not be taken for it: next to it, the file's old mistakes would look like news
            self.with_poller(|p| {
                p.forget(Feed::Stations);
                p.forget_list(List::Registry, crate::now());
            });
        }
        *self.stations_answer.borrow_mut() = answer.map(Rc::from);
        *self.stations.borrow_mut() = Some(stored.unwrap_or_default());
        Ok(())
    }

    pub(super) async fn save_stations(&self) -> Result<()> {
        let text = self.with_stations(|s| serde_json::to_string(s))?;
        self.save_chunks(KEY_STATIONS, &text).await
    }

    /// Makes the finished list again, after one of its sources changed. The history says whose place is doubtful, so
    /// it follows.
    pub(super) async fn prepare_stations(&self) -> Result<()> {
        self.load_stations().await?;
        self.load_history().await?;
        let listed = self.with_history(|h| h.entries());
        if let Some(stations) = self.with_stations(|s| s.all(&listed)) {
            let text = serde_json::to_string(&StationList { stations })?;
            if self.stations_answer.borrow().as_deref() != Some(text.as_str()) {
                *self.stations_answer.borrow_mut() = Some(text.as_str().into());
                self.details.borrow_mut().clear(); // each names those around its quake
                self.state.storage().put(KEY_STATIONS_ANSWER, text).await?;
            }
        }
        self.prepare_history(true).await
    }

    /// BMKG's stations as in the finished list.
    pub(super) fn known_stations(&self) -> Vec<Station> {
        let answer = self.stations_answer.borrow();
        let list = answer
            .as_deref()
            .and_then(|text| serde_json::from_str::<StationList>(text).ok());
        list.map(|list| list.stations).unwrap_or_default()
    }
}
