//! The whole public surface: which requests exist and which values they accept.

use worker::Method;

use crate::error::ApiError;
use crate::parse::{is_bmg_id, is_wib_id};
use crate::watch::is_id;

#[derive(Debug, PartialEq)]
pub enum Route {
    Quakes {
        hours: u32,
        min_mag: f64,
    },
    Quake(String),
    Arrivals(String),
    Picture(String),
    Live,
    Stations,
    StationHistory,
    Tsunamis,
    Health,
    /// The owner's area alerts. Each of these needs the key.
    Watchdog,
    WatchPreview,
    Watch(String),
    WatchTest(String),
}

impl Route {
    pub fn needs_key(&self) -> bool {
        matches!(
            self,
            Self::Watchdog | Self::WatchPreview | Self::Watch(_) | Self::WatchTest(_)
        )
    }

    pub fn answers(&self, method: &Method) -> bool {
        match self {
            Self::WatchPreview | Self::WatchTest(_) => *method == Method::Post,
            Self::Watch(_) => matches!(method, Method::Put | Method::Delete),
            // the runtime leaves the body out for HEAD
            _ => matches!(method, Method::Get | Method::Head),
        }
    }
}

const DEFAULT_HOURS: u32 = 168;
/// BMKG's longest list covers 90 days.
const MAX_HOURS: u32 = 2160;

/// `path` is still percent-encoded, so an encoded id is refused, not decoded.
pub fn parse(path: &str, query: Option<&str>) -> Result<Route, ApiError> {
    let mut parts = path.strip_prefix("/v1/").ok_or(ApiError::NoRoute)?.split('/');
    let route = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("quakes"), None, ..) => quakes(query.unwrap_or_default())?,
        (Some("quakes"), Some(id), None, _) => Route::Quake(quake_id(id)?),
        (Some("quakes"), Some(id), Some("arrivals"), None) => Route::Arrivals(quake_id(id)?),
        (Some("quakes"), Some(id), Some("picture.png"), None) => Route::Picture(quake_id(id)?),
        (Some("live"), None, ..) => Route::Live,
        (Some("stations"), None, ..) => Route::Stations,
        (Some("station-history"), None, ..) => Route::StationHistory,
        (Some("tsunamis"), None, ..) => Route::Tsunamis,
        (Some("health"), None, ..) => Route::Health,
        (Some("watchdog"), None, ..) => Route::Watchdog,
        (Some("watchdog"), Some("preview"), None, _) => Route::WatchPreview,
        (Some("watchdog"), Some(id), None, _) if is_id(id) => Route::Watch(id.to_string()),
        (Some("watchdog"), Some(id), Some("test"), None) if is_id(id) => Route::WatchTest(id.to_string()),
        _ => return Err(ApiError::NoRoute),
    };
    Ok(route)
}

fn quake_id(id: &str) -> Result<String, ApiError> {
    if is_bmg_id(id) || is_wib_id(id) {
        Ok(id.to_string())
    } else {
        Err(ApiError::BadId)
    }
}

fn quakes(query: &str) -> Result<Route, ApiError> {
    let value = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    };
    let hours = match value("hours") {
        None => DEFAULT_HOURS,
        Some(text) => text
            .parse()
            .ok()
            .filter(|h| (1..=MAX_HOURS).contains(h))
            .ok_or(ApiError::BadQuery("hours must be a whole number from 1 to 2160."))?,
    };
    let min_mag = match value("minMag") {
        None => 0.0,
        Some(text) => text
            .parse()
            .ok()
            .filter(|m| (0.0..=10.0).contains(m))
            .ok_or(ApiError::BadQuery("minMag must be a number from 0 to 10."))?,
    };
    Ok(Route::Quakes { hours, min_mag })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_routes() {
        let ok = |path, query| parse(path, query).unwrap();
        assert_eq!(
            ok("/v1/quakes", None),
            Route::Quakes {
                hours: 168,
                min_mag: 0.0
            }
        );
        assert_eq!(
            ok("/v1/quakes", Some("minMag=4.5&hours=24&x=1")),
            Route::Quakes {
                hours: 24,
                min_mag: 4.5
            }
        );
        assert_eq!(
            ok("/v1/quakes/bmg2026yrvr", None),
            Route::Quake("bmg2026yrvr".into())
        );
        assert_eq!(
            ok("/v1/quakes/20261208080640/arrivals", None),
            Route::Arrivals("20261208080640".into())
        );
        assert_eq!(
            (
                ok("/v1/live", None),
                ok("/v1/stations", None),
                ok("/v1/station-history", None),
                ok("/v1/tsunamis", None),
                ok("/v1/health", None)
            ),
            (
                Route::Live,
                Route::Stations,
                Route::StationHistory,
                Route::Tsunamis,
                Route::Health
            )
        );
    }

    #[test]
    fn hostile_ids_are_refused() {
        for id in [
            "..",
            "%2e%2e",
            "bmg2026yrvr%2F..",
            "bmg2026yrvr?x",
            "bmg2026yrvr.txt",
            "lastQL.json",
            "https:%2F%2Fexample.com",
            "20261208080640_rev",
            "'%20OR%201=1",
            "BMG2026YRVR",
            "",
        ] {
            assert_eq!(
                parse(&format!("/v1/quakes/{id}"), None),
                Err(ApiError::BadId),
                "{id}"
            );
        }
        for path in [
            "/",
            "/v1",
            "/v1/",
            "/v2/quakes",
            "/v1/quakes/bmg2026yrvr/history",
            "/v1/quakes/bmg2026yrvr/arrivals/x",
            "/v1/live/x",
            "/v1/tsunamis/20260815050037",
            "//v1/quakes",
        ] {
            assert_eq!(parse(path, None), Err(ApiError::NoRoute), "{path}");
        }
    }

    #[test]
    fn queries_are_checked() {
        for query in [
            "hours=0",
            "hours=-1",
            "hours=2161",
            "hours=x",
            "hours=",
            "hours=1.5",
            "minMag=NaN",
            "minMag=-1",
            "minMag=11",
            "minMag=inf",
        ] {
            assert!(
                matches!(parse("/v1/quakes", Some(query)), Err(ApiError::BadQuery(_))),
                "{query}"
            );
        }
    }

    #[test]
    fn the_owners_addresses() {
        let route = |path: &str| parse(path, None);
        assert_eq!(route("/v1/watchdog"), Ok(Route::Watchdog));
        assert_eq!(route("/v1/watchdog/preview"), Ok(Route::WatchPreview));
        assert_eq!(
            route("/v1/watchdog/abcd1234"),
            Ok(Route::Watch("abcd1234".into()))
        );
        assert_eq!(
            route("/v1/watchdog/abcd1234/test"),
            Ok(Route::WatchTest("abcd1234".into()))
        );
        for bad in [
            "/v1/watchdog/",
            "/v1/watchdog/a",
            "/v1/watchdog/abcd1234/",
            "/v1/watchdog/abcd1234/test/x",
            "/v1/watchdog/abcd%201234",
        ] {
            assert_eq!(route(bad), Err(ApiError::NoRoute), "{bad}");
        }
        assert!(
            Route::Watch("abcd1234".into()).answers(&Method::Put) && !Route::Watchdog.answers(&Method::Post)
        );
        assert!(
            Route::Health.answers(&Method::Get)
                && !Route::Health.answers(&Method::Put)
                && !Route::Health.needs_key()
        );
    }

    #[test]
    fn head_is_answered_where_get_is() {
        for (path, get) in [
            ("/v1/quakes", true),
            ("/v1/quakes/bmg2026yrvr", true),
            ("/v1/quakes/bmg2026yrvr/arrivals", true),
            ("/v1/quakes/bmg2026yrvr/picture.png", true),
            ("/v1/live", true),
            ("/v1/stations", true),
            ("/v1/station-history", true),
            ("/v1/tsunamis", true),
            ("/v1/health", true),
            ("/v1/watchdog", true),
            ("/v1/watchdog/preview", false),
            ("/v1/watchdog/abcd1234", false),
            ("/v1/watchdog/abcd1234/test", false),
        ] {
            let route = parse(path, None).unwrap();
            let answers = [Method::Get, Method::Head].map(|m| route.answers(&m));
            assert_eq!(answers, [get, get], "{path}");
        }
    }
}
