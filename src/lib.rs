//! Earthquake API for Indonesia, from BMKG's public files. It is described in `static/openapi.yaml`.
//!
//! The Worker itself only checks and forwards. Everything that costs time runs in the Durable Object
//! (`hub.rs`), which has far more CPU time per request on the Free plan (30 s against 10 ms).

use worker::{Context, Env, Method, Request, Response, Result, event};

mod catalog;
mod detail;
mod discord;
mod error;
mod feeds;
mod files;
mod gauges;
mod gfz;
mod history;
mod hub;
mod limit;
mod model;
mod month;
mod narrative;
mod parse;
mod picture;
mod registry;
mod respond;
mod route;
mod schedule;
mod seismographs;
mod stations;
mod template;
#[cfg(test)]
mod testing;
mod time;
mod towns;
mod travel;
mod tsunami;
mod upstream;
mod watch;
mod water;

use crate::error::ApiError;
use crate::route::Route;

pub use crate::hub::QuakeHub;

/// The current time in Unix milliseconds.
fn now() -> time::Ms {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let url = req.url()?;
    if req.method() == Method::Options {
        return respond::preflight(url.path().starts_with("/v1/watchdog"));
    }
    let route = match route::parse(url.path(), url.query()) {
        Ok(route) => route,
        Err(error) => return respond::error(error),
    };
    if !route.answers(&req.method()) {
        return respond::error(ApiError::MethodNotAllowed);
    }
    let headers = req.headers();
    let client = limit::client_key(headers.get("CF-Connecting-IP")?.as_deref());
    if !limit::allows(&env, &route, client).await {
        return respond::error(ApiError::RateLimited);
    }
    if route.needs_key() {
        // without a key in the Worker's settings there is no such feature
        let Ok(key) = env.secret("WATCHDOG_KEY") else {
            return respond::error(ApiError::NoRoute);
        };
        if !limit::is_owner(headers.get("Authorization")?.as_deref(), &key.to_string()) {
            return respond::error(ApiError::Unauthorized);
        }
    }
    if route == Route::Live
        && !headers
            .get("Upgrade")?
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        return respond::error(ApiError::UpgradeRequired);
    }
    // one object for the world, close to its readers
    let hub = env
        .durable_object("QUAKE_HUB")?
        .get_by_name_with_location_hint("bmkg", "apac")?;
    match hub.fetch_with_request(req).await {
        Ok(response) => Ok(response),
        Err(why) => {
            worker::console_error!("hub: {why}");
            respond::error(ApiError::Internal)
        }
    }
}

#[cfg(test)]
mod tests {
    /// A product states facts. It never talks about its makers, nor to its reader.
    #[test]
    fn no_public_text_says_we_or_your() {
        let texts = [
            include_str!("../static/openapi.yaml"),
            include_str!("../static/docs.html"),
            &crate::watch::PRESETS.map(|(_, text)| text).concat(),
        ];
        for line in texts.concat().to_lowercase().lines() {
            let mut words = line.split(|c: char| !c.is_alphanumeric());
            let bad = words.find(|w| matches!(*w, "we" | "our" | "ours" | "us" | "your" | "yours"));
            assert_eq!(bad, None, "{line}");
        }
    }
}
