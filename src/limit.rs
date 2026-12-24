//! Per-address request limits. Many Indonesian phones share one address (CGNAT), so they are generous.

use std::collections::HashMap;
use std::net::IpAddr;

use worker::Env;

use crate::month;
use crate::route::Route;
use crate::time::{HOUR, Ms};

/// Open live connections: in total, and from one address.
pub const MAX_CLIENTS: usize = 2000;
pub const MAX_PER_ADDRESS: usize = 50;
/// A socket we closed stays listed until its page answers, so all listed ones have a ceiling too.
pub const MAX_HELD: usize = MAX_CLIENTS + 1000;
/// When full, a group gives up a socket only if it has this many more than the newcomer's group would have. It
/// then still has more than that one, so even groups never trade places.
const CLEARLY_MORE: usize = 2;

/// The binding in `wrangler.toml` that counts this route.
fn binding(route: &Route) -> &'static str {
    match route {
        Route::Live => "LIMIT_LIVE",
        // a list that goes back into the stored days reads up to 24 rows and builds a large answer
        Route::Quakes { hours, min_mag }
            if !month::needed(-Ms::from(*hours) * HOUR, *min_mag, 0).is_empty() =>
        {
            "LIMIT_DETAIL"
        }
        // these can cause requests to BMKG and GFZ
        Route::Quake(_) | Route::Arrivals(_) | Route::Picture(_) => "LIMIT_DETAIL",
        // before the key is looked at, so guessing it is slow
        Route::Watchdog | Route::WatchPreview | Route::Watch(_) | Route::WatchTest(_) => "LIMIT_WATCHDOG",
        Route::Quakes { .. } | Route::Stations | Route::StationHistory | Route::Tsunamis | Route::Health => {
            "LIMIT_READ"
        }
    }
}

/// IPv4 as it is, IPv6 by its /64: one subscriber usually holds a whole /64.
pub fn client_key(address: Option<&str>) -> String {
    match address
        .and_then(|a| a.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
    {
        Some(IpAddr::V4(v4)) => v4.to_string(),
        Some(IpAddr::V6(v6)) => {
            let [a, b, c, d, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}")
        }
        None => "unknown".to_string(),
    }
}

/// A socket's tag without its last part: an IPv4 address stays whole, an IPv6 /64 becomes its /48.
fn group(tag: &str) -> &str {
    tag.rsplit_once(':').map_or(tag, |(wider, _)| wider)
}

/// The live feed is full: which socket makes room for one tagged `newcomer`? `tags` are those of the open
/// sockets, newest first. The answer is the place in `tags` of the oldest one in the largest group, or None when no
/// group has clearly more than the newcomer's.
pub fn to_evict(tags: &[String], newcomer: &str) -> Option<usize> {
    let mut sizes: HashMap<&str, usize> = HashMap::new();
    for tag in tags {
        *sizes.entry(group(tag)).or_default() += 1;
    }
    let after = sizes.get(group(newcomer)).map_or(1, |own| own + 1);
    let largest = sizes.values().copied().max()?;
    if largest < after + CLEARLY_MORE {
        return None;
    }
    tags.iter()
        .rposition(|tag| sizes.get(group(tag)) == Some(&largest))
}

/// True when the request may go on. A broken limiter lets it through: this is an earthquake service.
pub async fn allows(env: &Env, route: &Route, client: String) -> bool {
    let name = binding(route);
    let outcome = async { env.rate_limiter(name)?.limit(client).await }.await;
    match outcome {
        Ok(outcome) => outcome.success,
        Err(why) => {
            worker::console_error!("limiter {name}: {why}");
            true
        }
    }
}

/// Shorter keys could be guessed, so they do not open anything.
const SHORTEST_KEY: usize = 20;

/// Whether `header` is `Bearer <key>`. Takes as long for a nearly right key as for a wrong one.
pub fn is_owner(header: Option<&str>, key: &str) -> bool {
    let given = header.and_then(|h| h.strip_prefix("Bearer ")).unwrap_or_default();
    let differs = given
        .bytes()
        .zip(key.bytes())
        .fold(0, |all, (a, b)| all | (a ^ b));
    key.len() >= SHORTEST_KEY && given.len() == key.len() && std::hint::black_box(differs) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_key_opens() {
        let key = "0123456789abcdefghij";
        assert!(is_owner(Some("Bearer 0123456789abcdefghij"), key));
        for bad in [
            None,
            Some(""),
            Some("Bearer "),
            Some(key),
            Some("Bearer 0123456789abcdefghi"),
            Some("Bearer 0123456789abcdefghiJ"),
            Some("Bearer 0123456789abcdefghijk"),
            Some("bearer 0123456789abcdefghij"),
        ] {
            assert!(!is_owner(bad, key), "{bad:?}");
        }
        assert!(!is_owner(Some("Bearer "), "") && !is_owner(Some("Bearer short"), "short"));
    }

    #[test]
    fn one_key_per_subscriber() {
        assert_eq!(client_key(Some(" 203.0.113.7 ")), "203.0.113.7");
        assert_eq!(client_key(Some("::ffff:203.0.113.7")), "203.0.113.7");
        assert_eq!(client_key(Some("2001:db8:1:2:aaaa::1")), "2001:db8:1:2");
        assert_eq!(client_key(Some("2001:DB8:1:2::9")), "2001:db8:1:2");
        for bad in [None, Some(""), Some("x, y")] {
            assert_eq!(client_key(bad), "unknown");
        }
    }

    /// `count` sockets with one tag.
    fn sockets(tag: &str, count: usize) -> Vec<String> {
        vec![tag.to_string(); count]
    }

    #[test]
    fn the_largest_group_gives_up_its_oldest_socket() {
        let tags = [
            sockets("198.51.100.1", 1),
            sockets("203.0.113.7", 3),
            sockets("198.51.100.2", 1),
        ]
        .concat();
        assert_eq!(to_evict(&tags, "192.0.2.1"), Some(3), "newest first, so the last");
        assert_eq!(to_evict(&tags, "unknown"), Some(3));
        assert_eq!(to_evict(&[], "192.0.2.1"), None);
    }

    #[test]
    fn an_ipv6_48_counts_as_one_group() {
        let many = |i| client_key(Some(&format!("2001:db8:1:{i:x}::1")));
        let mut tags: Vec<String> = (0..40).map(many).collect();
        tags.extend(sockets("203.0.113.7", 30));
        assert_eq!(to_evict(&tags, "192.0.2.1"), Some(39), "40 addresses of one /48");
        assert_eq!(to_evict(&tags, &many(99)), None, "no more for that /48");
        assert_eq!(to_evict(&tags, "203.0.113.7"), Some(39));
        // another /48 is another group
        assert_eq!(to_evict(&tags, "2001:db8:2:1"), Some(39));
    }

    #[test]
    fn a_socket_is_only_taken_from_a_clearly_larger_group() {
        let single: Vec<String> = (0..50).map(|i| format!("198.51.100.{i}")).collect();
        assert_eq!(to_evict(&single, "192.0.2.1"), None);
        let tags = [sockets("203.0.113.7", 5), sockets("192.0.2.1", 3)].concat();
        assert_eq!(to_evict(&tags, "192.0.2.1"), None, "5 against 4");
        assert_eq!(to_evict(&tags, "203.0.113.7"), None, "its own group");
        assert_eq!(to_evict(&tags, "192.0.2.9"), Some(4), "5 against 1");
        // the one that lost its place cannot take it back
        let after = [sockets("192.0.2.9", 1), sockets("203.0.113.7", 1)].concat();
        assert_eq!(to_evict(&after, "203.0.113.7"), None);
    }

    #[test]
    fn long_lists_count_as_details() {
        let list = |hours, min_mag| binding(&Route::Quakes { hours, min_mag });
        assert_eq!(list(192, 0.0), "LIMIT_READ");
        assert_eq!(list(193, 0.0), "LIMIT_DETAIL");
        assert_eq!(list(720, 4.4), "LIMIT_DETAIL");
        assert_eq!(list(2160, 0.0), "LIMIT_DETAIL");
        assert_eq!(list(2160, 4.5), "LIMIT_READ");
        assert_eq!(binding(&Route::Health), "LIMIT_READ");
    }
}
