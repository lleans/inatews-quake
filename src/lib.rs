//! Earthquake API for Indonesia, from BMKG's public files. It is described in `static/openapi.yaml`.
//!
//! The Worker itself only checks and forwards. Everything that costs time runs in the Durable Object
//! (`hub.rs`), which has far more CPU time per request on the Free plan (30 s against 10 ms).

use worker::{Context, Env, Method, Request, Response, Result, event};

mod catalog;
mod detail;
mod error;
mod feeds;
mod files;
mod gfz;
mod history;
mod hub;
mod limit;
mod model;
mod month;
mod narrative;
mod parse;
mod positions;
mod respond;
mod route;
mod schedule;
#[cfg(test)]
mod testing;
mod time;
mod tsunami;
mod upstream;

use crate::error::ApiError;
use crate::route::Route;

pub use crate::hub::QuakeHub;

/// The current time in Unix milliseconds.
fn now() -> time::Ms {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    match req.method() {
        Method::Get => {}
        Method::Options => return respond::preflight(),
        _ => return respond::error(ApiError::MethodNotAllowed),
    }
    let url = req.url()?;
    let route = match route::parse(url.path(), url.query()) {
        Ok(route) => route,
        Err(error) => return respond::error(error),
    };
    let headers = req.headers();
    let client = limit::client_key(headers.get("CF-Connecting-IP")?.as_deref());
    if !limit::allows(&env, &route, client).await {
        return respond::error(ApiError::RateLimited);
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
