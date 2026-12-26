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
            Self::NoRoute => (404, "not_found", "Not found. See /docs."),
            Self::BadId => (
                400,
                "bad_id",
                "Invalid quake id. Example: bmg2026yrvr or 20261208080640.",
            ),
            Self::BadQuery(why) => (400, "bad_query", why),
            Self::MethodNotAllowed => (405, "method_not_allowed", "Method not allowed."),
            Self::UpgradeRequired => (426, "upgrade_required", "WebSocket required."),
            Self::UnknownQuake => (404, "unknown_quake", "Unknown quake id."),
            Self::Unauthorized => (401, "unauthorized", "Missing or wrong key."),
            Self::BadBody => (400, "bad_body", "Invalid request."),
            Self::RateLimited => (429, "rate_limited", "Too many requests."),
            Self::LiveFull => (503, "live_full", "Live feed full."),
            Self::NoData => (503, "no_data", "No data from BMKG yet."),
            Self::Internal => (500, "internal", "Internal error."),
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
