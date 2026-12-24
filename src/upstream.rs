//! Requests to BMKG's bucket and GFZ. Only fixed file names and checked ids ever reach an address.

use std::time::Duration;

use futures_util::future::{Either, select};
use futures_util::stream::{Stream, StreamExt};
use worker::{
    AbortController, CacheMode, Delay, Fetch, Headers, Method, Request, RequestInit, Response, ResponseBody,
};

use crate::time::{Ms, SECOND};

/// `BMKG_BASE` is read when compiling, for tests against a stand-in server. A deployed Worker has no switch.
const BUCKET: &str = match option_env!("BMKG_BASE") {
    Some(test_server) => test_server,
    None => "https://bmkg-content-inatews.storage.googleapis.com",
};
/// The largest file is BMKG's 7-day list, about 0.4 MB.
const MAX_BYTES: u64 = 5_000_000;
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

async fn body(mut response: Response) -> worker::Result<Vec<u8>> {
    let length = response
        .headers()
        .get("content-length")?
        .and_then(|v| v.parse::<u64>().ok());
    if length.is_some_and(|n| n > MAX_BYTES) {
        return Err(too_large());
    }
    // the header may be missing or wrong, so the bytes are counted as they arrive
    match response.body() {
        ResponseBody::Stream(_) => capped(response.stream()?, MAX_BYTES).await,
        _ => response.bytes().await,
    }
}

fn too_large() -> worker::Error {
    worker::Error::RustError("file is unexpectedly large".into())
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
                return Err(worker::Error::RustError(format!("status {status}")));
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
            status => Err(worker::Error::RustError(format!("status {status}"))),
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

/// GFZ's answer as text. None when it has nothing for this time and place (204 or 404).
pub async fn gfz(url: &str) -> Result<Option<String>, String> {
    send(
        Method::Get,
        url,
        None,
        40 * SECOND,
        async |response: Response| match response.status_code() {
            204 | 404 => Ok(None),
            200 => Ok(Some(String::from_utf8_lossy(&body(response).await?).into_owned())),
            status => Err(worker::Error::RustError(format!("status {status}"))),
        },
    )
    .await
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
