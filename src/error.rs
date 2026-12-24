//! Every answer that is not a 2xx, as the contract's `ApiError`.

use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiError {
    NoRoute,
    BadId,
    BadQuery(&'static str),
    MethodNotAllowed,
    UpgradeRequired,
    UnknownQuake,
    /// The owner's key is missing or wrong.
    Unauthorized,
    BadBody,
    RateLimited,
    /// The live feed has no room for another client.
    LiveFull,
    /// Nothing has been read from BMKG yet.
    NoData,
    Internal,
}

impl ApiError {
    pub fn describe(self) -> (u16, &'static str, &'static str) {
        match self {
            Self::NoRoute => (404, "not_found", "There is nothing at this address. See /docs."),
            Self::BadId => (
                400,
                "bad_id",
                "A quake id looks like bmg2026yrvr or 20261208080640.",
            ),
            Self::BadQuery(why) => (400, "bad_query", why),
            Self::MethodNotAllowed => (
                405,
                "method_not_allowed",
                "This address does not answer this kind of request.",
            ),
            Self::UpgradeRequired => (426, "upgrade_required", "Open this address as a WebSocket."),
            Self::UnknownQuake => (404, "unknown_quake", "BMKG's lists have no quake with this id."),
            Self::Unauthorized => (401, "unauthorized", "The key is not right."),
            Self::BadBody => (400, "bad_body", "This is not a usable request."),
            Self::RateLimited => (
                429,
                "rate_limited",
                "Too many requests from this address. Wait a little.",
            ),
            Self::LiveFull => (503, "live_full", "The live feed is full. Try again later."),
            Self::NoData => (
                503,
                "no_data",
                "Nothing has been received from BMKG yet. Try again shortly.",
            ),
            Self::Internal => (500, "internal", "Something went wrong here, not at BMKG."),
        }
    }

    pub fn retry_after(self) -> Option<&'static str> {
        match self {
            Self::RateLimited | Self::LiveFull => Some("30"),
            Self::NoData => Some("5"),
            _ => None,
        }
    }

    pub fn body(self) -> String {
        let (_, code, message) = self.describe();
        json!({ "error": { "code": code, "message": message } }).to_string()
    }
}
