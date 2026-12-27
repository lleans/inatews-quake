//! Requests to BMKG's bucket, GFZ and the services with lists of stations. Only fixed file names and checked ids ever
//! reach an address.

use std::cell::Cell;
use std::time::Duration;

use futures_util::future::{Either, select};
use futures_util::stream::{Stream, StreamExt};
use worker::{
    AbortController, CacheMode, Delay, Fetch, Headers, Method, Request, RequestInit, RequestRedirect,
    Response, ResponseBody,
};

use crate::discord::{self, Webhook};
use crate::registry;
use crate::stations::Entries;
use crate::time::{MINUTE, Ms, SECOND};

/// `BMKG_BASE` is read when compiling, for tests against a stand-in server. A deployed Worker has no switch.
const BUCKET: &str = match option_env!("BMKG_BASE") {
    Some(test_server) => test_server,
    None => "https://bmkg-content-inatews.storage.googleapis.com",
};
/// The largest file is BMKG's 7-day list, about 0.4 MB.
const MAX_BYTES: u64 = 5_000_000;
/// Discord answers with the whole message, at most some 50 KB.
const MAX_ANSWER: u64 = 100_000;
const FILE_TIMEOUT: Ms = 8 * SECOND;

/// A file that may not exist.
pub enum Got {
    Found(Vec<u8>),
    /// Not published. The bucket says 403 for that, and also serves empty files.
    Absent,
    /// No usable answer: it may or may not exist.
    Failed,
}

/// Answer to "give me this feed if it changed".
pub enum Polled {
    Unchanged,
    New {
        body: Vec<u8>,
        etag: Option<String>,
        version: i64,
    },
}

pub fn url(path: &str) -> String {
    format!("{BUCKET}/{path}")
}

/// Runs a request and `read` its answer, both within `timeout`.
async fn send<T>(
    method: Method,
    url: &str,
    etag: Option<&str>,
    timeout: Ms,
    read: impl AsyncFnOnce(Response) -> worker::Result<T>,
) -> Result<T, String> {
    let headers = Headers::new();
    if let Some(etag) = etag {
        headers.set("If-None-Match", etag).map_err(|e| e.to_string())?;
    }
    let mut init = RequestInit::new();
    // no-store: Cloudflare's own cache must not sit between BMKG and the poller
    init.with_method(method)
        .with_headers(headers)
        .with_cache(CacheMode::NoStore);
    let request = Request::new_with_init(url, &init).map_err(|e| e.to_string())?;
    run(request, timeout, read).await
}

async fn run<T>(
    request: Request,
    timeout: Ms,
    read: impl AsyncFnOnce(Response) -> worker::Result<T>,
) -> Result<T, String> {
    let abort = AbortController::default();
    let signal = abort.signal();
    let work = Box::pin(async {
        let response = Fetch::Request(request).send_with_signal(&signal).await?;
        read(response).await
    });
    let limit = Delay::from(Duration::from_millis(timeout.unsigned_abs()));
    match select(work, Box::pin(limit)).await {
        Either::Left((result, _)) => result.map_err(|e| e.to_string()),
        Either::Right(_) => {
            abort.abort();
            Err(format!("no answer in {timeout} ms"))
        }
    }
}

async fn body(response: Response) -> worker::Result<Vec<u8>> {
    body_within(response, MAX_BYTES).await
}

async fn body_within(mut response: Response, max: u64) -> worker::Result<Vec<u8>> {
    let length = response
        .headers()
        .get("content-length")?
        .and_then(|v| v.parse::<u64>().ok());
    if length.is_some_and(|n| n > max) {
        return Err(too_large());
    }
    // the header may be missing or wrong, so the bytes are counted as they arrive
    match response.body() {
        ResponseBody::Stream(_) => capped(response.stream()?, max).await,
        _ => response.bytes().await,
    }
}

fn too_large() -> worker::Error {
    worker::Error::RustError("file is unexpectedly large".into())
}

/// Not every failure is a fault: a service can also turn us away.
fn failure(status: u16) -> worker::Error {
    let refused = if matches!(status, 403 | 429) {
        "refused, "
    } else {
        ""
    };
    worker::Error::RustError(format!("{refused}status {status}"))
}

/// All of `chunks`, stopping as soon as they pass `max` bytes.
async fn capped(
    mut chunks: impl Stream<Item = worker::Result<Vec<u8>>> + Unpin,
    max: u64,
) -> worker::Result<Vec<u8>> {
    let mut all = Vec::new();
    while let Some(chunk) = chunks.next().await {
        all.append(&mut chunk?);
        if all.len() as u64 > max {
            return Err(too_large());
        }
    }
    Ok(all)
}

pub async fn poll(file: &str, etag: Option<&str>, timeout: Ms) -> Result<Polled, String> {
    send(
        Method::Get,
        &url(file),
        etag,
        timeout,
        async |response: Response| {
            let status = response.status_code();
            if status == 304 {
                return Ok(Polled::Unchanged);
            }
            if status != 200 {
                return Err(failure(status));
            }
            let etag = response.headers().get("etag")?;
            let version = version(&response)?;
            Ok(Polled::New {
                body: body(response).await?,
                etag,
                version,
            })
        },
    )
    .await
}

/// The upload time in microseconds: grows with every version of the file.
fn version(response: &Response) -> worker::Result<i64> {
    let generation = response.headers().get("x-goog-generation")?;
    Ok(generation
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| crate::now() * 1000))
}

/// A file with its version. None when it is not published.
pub async fn get_with_version(path: &str) -> Result<Option<(Vec<u8>, i64)>, String> {
    send(
        Method::Get,
        &url(path),
        None,
        FILE_TIMEOUT,
        async |response: Response| match response.status_code() {
            200 => {
                let version = version(&response)?;
                let body = body(response).await?;
                Ok((!body.is_empty()).then_some((body, version)))
            }
            403 | 404 => Ok(None),
            status => Err(failure(status)),
        },
    )
    .await
}

pub async fn get(path: &str) -> Got {
    file(Method::Get, path).await
}

pub async fn get_owned(path: String) -> Got {
    file(Method::Get, &path).await
}

/// Found with an empty body when the file exists and has content.
pub async fn exists(path: &str) -> Got {
    file(Method::Head, path).await
}

async fn file(method: Method, path: &str) -> Got {
    let head = method == Method::Head;
    let result = send(
        method,
        &url(path),
        None,
        FILE_TIMEOUT,
        async |response: Response| {
            let empty = response.headers().get("content-length")?.as_deref() == Some("0");
            Ok(match response.status_code() {
                200 if empty => Got::Absent,
                200 if head => Got::Found(Vec::new()),
                200 => match body(response).await? {
                    body if body.is_empty() => Got::Absent,
                    body => Got::Found(body),
                },
                403 | 404 => Got::Absent,
                _ => Got::Failed,
            })
        },
    )
    .await;
    result.unwrap_or_else(|why| {
        worker::console_warn!("bmkg {path}: {why}");
        Got::Failed
    })
}

/// GFZ's answer as text. None when it has nothing for this time and place. That is 204: by the FDSN's rules, 404 means
/// it only on request, and is a fault of the service otherwise.
pub async fn gfz(url: &str) -> Result<Option<String>, String> {
    send(
        Method::Get,
        url,
        None,
        40 * SECOND,
        async |response: Response| match response.status_code() {
            204 => Ok(None),
            200 => Ok(Some(String::from_utf8_lossy(&body(response).await?).into_owned())),
            status => Err(failure(status)),
        },
    )
    .await
}

/// The services with lists of stations. With `LISTS_BASE`, for tests, all of them are the stand-in server.
pub const ISC: &str = elsewhere("https://www.isc.ac.uk");
pub const EARTHSCOPE: &str = elsewhere("https://service.earthscope.org");
pub const EARTHSCOPE_LIVE: &str = elsewhere("https://rtserve.earthscope.org");
pub const IOC: &str = elsewhere("https://www.ioc-sealevelmonitoring.org");

const fn elsewhere(host: &'static str) -> &'static str {
    match option_env!("LISTS_BASE") {
        Some(test_server) => test_server,
        None => host,
    }
}

/// EarthScope takes 15 s to count its data.
const LIST_TIMEOUT: Ms = MINUTE;
/// A Worker sends none by itself, and some servers refuse that.
const AGENT: &str = "earthquake-alert/1.0";

/// Asks for a list of another service. `read` gets a good answer, or one that says "unchanged".
async fn ask<T>(
    url: &str,
    etag: Option<&str>,
    read: impl AsyncFnOnce(Response) -> worker::Result<T>,
) -> Result<T, String> {
    let build = || {
        let headers = Headers::new();
        headers.set("User-Agent", AGENT)?;
        if let Some(etag) = etag {
            headers.set("If-None-Match", etag)?;
        }
        let mut init = RequestInit::new();
        init.with_headers(headers).with_cache(CacheMode::NoStore);
        Request::new_with_init(url, &init)
    };
    let request = build().map_err(|e: worker::Error| e.to_string())?;
    run(request, LIST_TIMEOUT, async |response: Response| {
        match response.status_code() {
            200 | 304 => read(response).await,
            status => Err(failure(status)),
        }
    })
    .await
}

pub async fn list(url: &str) -> Result<Vec<u8>, String> {
    ask(url, None, body).await
}

/// ISC's registry, read while it arrives, with its etag. None when it has not changed.
pub async fn registry(etag: Option<&str>) -> Result<Option<(Entries, Option<String>)>, String> {
    let url = format!("{ISC}/registries/download/station_csv.zip");
    ask(&url, etag, async |mut response: Response| {
        if response.status_code() == 304 {
            return Ok(None);
        }
        let etag = response.headers().get("etag")?;
        let mut reader = registry::Reader::new(crate::now());
        let mut size = 0;
        let bad = |bad, size| worker::Error::RustError(format!("{bad:?}, {size} bytes"));
        let mut pieces = response.stream()?;
        while let Some(piece) = pieces.next().await {
            let piece = piece?;
            size += piece.len() as u64;
            if size > MAX_BYTES {
                return Err(too_large());
            }
            reader.read(&piece).map_err(|why| bad(why, size))?;
        }
        Ok(Some((reader.finish().map_err(|why| bad(why, size))?, etag)))
    })
    .await
}

/// A request with a body, which is not followed anywhere else.
fn with_body(
    method: Method,
    url: &str,
    kind: &str,
    body: worker::wasm_bindgen::JsValue,
) -> worker::Result<Request> {
    let headers = Headers::new();
    headers.set("Content-Type", kind)?;
    headers.set("User-Agent", AGENT)?;
    let mut init = RequestInit::new();
    init.with_method(method)
        .with_headers(headers)
        .with_body(Some(body))
        .with_redirect(RequestRedirect::Manual);
    Request::new_with_init(url, &init)
}

const HOOK_TIMEOUT: Ms = 10 * SECOND;

/// The address of a webhook is a secret, so it is in no error text.
fn to_webhook(method: Method, address: &str, message: &str) -> Result<Request, &'static str> {
    let address = match option_env!("HOOK_BASE") {
        Some(test_server) => ["https://hook.test", "https://discord.com"]
            .iter()
            .fold(address.to_string(), |at, host| at.replacen(host, test_server, 1)),
        None => address.to_string(),
    };
    with_body(method, &address, "application/json", message.into()).map_err(|_| "invalid address")
}

/// Sends a message to a webhook. Returns the status and, from Discord, the id under which it can be edited.
pub async fn send_message(address: &str, message: &str) -> Result<(u16, Option<String>), &'static str> {
    let at_discord = Webhook::of(address);
    let to = at_discord
        .as_ref()
        .map_or_else(|| address.to_string(), Webhook::to_send);
    let request = to_webhook(Method::Post, &to, message)?;
    // known before the rest of the answer: a message that was taken must not go out again because that is late or odd
    let status = Cell::new(None);
    let id = run(request, HOOK_TIMEOUT, async |response: Response| {
        let answered = response.status_code();
        status.set(Some(answered));
        if at_discord.is_none() || !(200..300).contains(&answered) {
            return Ok(None);
        }
        Ok(discord::message_id(&body_within(response, MAX_ANSWER).await?))
    })
    .await;
    let status = status.get().ok_or("no answer")?;
    Ok((status, id.ok().flatten()))
}

/// Replaces a message at Discord, which notifies nobody. Returns the status.
pub async fn edit_message(address: &str, id: &str, message: &str) -> Result<u16, &'static str> {
    let to = Webhook::of(address).ok_or("not Discord")?.to_edit(id);
    let request = to_webhook(Method::Patch, &to, &discord::whole(message))?;
    run(request, HOOK_TIMEOUT, async |response: Response| {
        Ok(response.status_code())
    })
    .await
    .map_err(|_| "no answer")
}

/// A free file host that takes uploads from scripts and needs no account. `PICTURE_HOST` is for tests.
/// (pomf.lain.la, tried first, turns away every request that comes from a Cloudflare Worker.)
const PICTURE_HOST: &str = match option_env!("PICTURE_HOST") {
    Some(test_server) => test_server,
    None => "https://qu.ax",
};

/// Puts a picture on the host and returns its address.
pub async fn upload(name: &str, png: &[u8]) -> Result<String, String> {
    const EDGE: &str = "quake-picture-7d1f0c3a9b";
    let head = format!(
        "--{EDGE}\r\nContent-Disposition: form-data; name=\"expiry\"\r\n\r\n-1\r\n\
         --{EDGE}\r\nContent-Disposition: form-data; name=\"files[]\"; filename=\"{name}.png\"\r\nContent-Type: image/png\r\n\r\n"
    );
    let tail = format!("\r\n--{EDGE}--\r\n");
    let form = [head.as_bytes(), png, tail.as_bytes()].concat();
    let form = worker::js_sys::Uint8Array::from(form.as_slice());
    let kind = format!("multipart/form-data; boundary={EDGE}");
    let request = with_body(
        Method::Post,
        &format!("{PICTURE_HOST}/upload"),
        &kind,
        form.into(),
    )
    .map_err(|e| e.to_string())?;
    let answer = run(request, 20 * SECOND, async |response: Response| {
        match response.status_code() {
            200 => body(response).await,
            status => Err(failure(status)),
        }
    })
    .await?;
    let id = uploaded(&answer).ok_or("an answer without an address")?;
    // The address in the answer is a page around the picture. This is the one that page gives to link previews.
    // It is in no documentation, so it is only used when a picture is really there.
    let address = format!("{PICTURE_HOST}/dc/{id}.png");
    let request = Request::new(&address, Method::Head).map_err(|e| e.to_string())?;
    let kind = run(request, 5 * SECOND, async |response: Response| {
        response.headers().get("Content-Type")
    })
    .await?;
    match kind.as_deref() {
        Some("image/png") => Ok(address),
        other => Err(format!("{address} is not the picture but {other:?}")),
    }
}

/// The name the host gave the file.
fn uploaded(answer: &[u8]) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_slice(answer).ok()?;
    let id = answer.pointer("/files/0/url")?.as_str()?.rsplit('/').next()?;
    let plain = (3..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric());
    plain.then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use futures_util::stream::{iter, repeat_with};

    use super::*;

    fn read(chunks: impl Stream<Item = worker::Result<Vec<u8>>> + Unpin) -> Option<Vec<u8>> {
        capped(chunks, 10).now_or_never().unwrap().ok()
    }

    #[test]
    fn only_a_plain_name_is_taken_from_the_picture_host() {
        let answer =
            |url: &str| uploaded(format!(r#"{{"files":[{{"url":"{url}"}}],"success":true}}"#).as_bytes());
        assert_eq!(answer("https://qu.ax/4OGwC").as_deref(), Some("4OGwC"));
        for bad in [
            "https://qu.ax/",
            "https://qu.ax/a?b=c",
            "https://qu.ax/..%2f..",
            "",
            "https://qu.ax/<b>x",
        ] {
            assert_eq!(answer(bad), None, "{bad}");
        }
        assert_eq!(uploaded(b"<html>"), None);
        assert_eq!(uploaded(br#"{"success":false}"#), None);
    }

    #[test]
    fn a_refused_request_is_told_from_a_failure() {
        let said = [403, 429, 404, 500].map(|status| failure(status).to_string());
        assert_eq!(
            said,
            [
                "refused, status 403",
                "refused, status 429",
                "status 404",
                "status 500"
            ]
        );
    }

    #[test]
    fn a_body_is_cut_off_at_the_limit() {
        let chunks = |sizes: &[usize]| iter(sizes.iter().map(|&n| Ok(vec![7; n])).collect::<Vec<_>>());
        assert_eq!(read(chunks(&[4, 0, 6])), Some(vec![7; 10]));
        assert_eq!(read(chunks(&[4, 6, 1])), None);
        assert_eq!(read(chunks(&[11])), None);
        // one that never ends
        assert_eq!(read(repeat_with(|| Ok(vec![7; 3]))), None);
        let broken = vec![Ok(vec![7]), Err(worker::Error::RustError("cut".into()))];
        assert_eq!(read(iter(broken)), None);
    }
}
