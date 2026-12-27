//! Turning results into HTTP answers with the same headers everywhere.

use std::fmt::Display;

use worker::{Headers, Response, Result};

use crate::error::ApiError;

const NO_STORE: &str = "no-store";

/// Reads are open to every site. Nothing here depends on who asks, and there are no cookies.
fn headers(cache: &str) -> Result<Headers> {
    let headers = Headers::new();
    for (name, value) in [
        ("Content-Type", "application/json; charset=utf-8"),
        ("Cache-Control", cache),
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Expose-Headers", "Retry-After"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
        (
            "Content-Security-Policy",
            "default-src 'none'; frame-ancestors 'none'",
        ),
    ] {
        headers.set(name, value)?;
    }
    Ok(headers)
}

/// `max_age` in seconds; 0 means the answer must not be stored.
pub fn json(body: &str, max_age: u32) -> Result<Response> {
    let cache = match max_age {
        0 => NO_STORE.to_string(),
        seconds => format!("public, max-age={seconds}"),
    };
    Ok(Response::ok(body)?.with_headers(headers(&cache)?))
}

/// For an answer that must never be outdated but rarely changes: browsers keep it and ask each time whether it
/// still holds. `known` is their `If-None-Match`; when it names this `version`, the answer goes without a body.
pub fn json_if_changed(body: &str, version: impl Display, known: Option<&str>) -> Result<Response> {
    let etag = format!("\"{version}\"");
    let headers = headers("no-cache")?;
    headers.set("ETag", &etag)?;
    // Cloudflare marks the tag as weak when it compresses the answer
    let holds = known.is_some_and(|tags| {
        tags.split(',')
            .any(|tag| tag.trim().trim_start_matches("W/") == etag)
    });
    let response = if holds {
        Response::empty()?.with_status(304)
    } else {
        Response::ok(body)?
    };
    Ok(response.with_headers(headers))
}

pub fn error(error: ApiError) -> Result<Response> {
    let headers = headers(NO_STORE)?;
    if let Some(seconds) = error.retry_after() {
        headers.set("Retry-After", seconds)?;
    }
    Ok(Response::ok(error.body())?
        .with_status(error.describe().0)
        .with_headers(headers))
}

/// The owner's input was understood but cannot be used; `why` is for them to read.
pub fn refused(why: &str) -> Result<Response> {
    let body = serde_json::json!({ "error": { "code": "refused", "message": why } }).to_string();
    Ok(Response::ok(body)?
        .with_status(422)
        .with_headers(headers(NO_STORE)?))
}

pub fn picture(png: &[u8]) -> Result<Response> {
    let headers = headers("public, max-age=300")?;
    headers.set("Content-Type", "image/png")?;
    Ok(Response::from_bytes(png.to_vec())?.with_headers(headers))
}

pub fn elsewhere(address: &str) -> Result<Response> {
    let headers = headers("public, max-age=300")?;
    headers.set("Location", address)?;
    Ok(Response::empty()?.with_status(302).with_headers(headers))
}

pub fn preflight(for_owner: bool) -> Result<Response> {
    let headers = headers(NO_STORE)?;
    if for_owner {
        headers.set(
            "Access-Control-Allow-Methods",
            "GET, HEAD, PUT, POST, DELETE, OPTIONS",
        )?;
        headers.set("Access-Control-Allow-Headers", "Authorization, Content-Type")?;
    } else {
        headers.set("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")?;
    }
    headers.set("Access-Control-Max-Age", "86400")?;
    Ok(Response::empty()?.with_status(204).with_headers(headers))
}
