//! Recorded arrival times. BMKG publishes none, but GFZ (GEOFON) has picks for the stations it runs with BMKG.

use std::collections::BTreeMap;

use roxmltree::{Document, Node};

use crate::model::{Arrivals, ArrivalsState, Pick};
use crate::time::{Ms, SECOND, format, parse_utc};

/// GFZ had none of BMKG's 1,167 quakes below M4 in the week to 2026-12-23, and most from M4.5.
pub const MIN_MAG: f64 = 3.8;
const HOST: &str = match option_env!("GFZ_BASE") {
    Some(test_server) => test_server,
    None => "https://geofon.gfz.de",
};
const WINDOW: Ms = 45 * SECOND;
const DEGREES: f64 = 1.5;

/// Every part is a number we formatted ourselves. A circle, as a box may not cross the 180° meridian.
pub fn query_url(time: Ms, lat: f64, lon: f64) -> String {
    let at = |ms: Ms| format(ms).chars().take(19).collect::<String>();
    format!(
        "{HOST}/fdsnws/event/1/query?format=xml&includearrivals=true&starttime={}&endtime={}\
         &latitude={lat:.2}&longitude={lon:.2}&maxradius={DEGREES}",
        at(time - WINDOW),
        at(time + WINDOW),
    )
}

fn all<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.descendants()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

/// Direct children only: searching whole subtrees again and again takes far too long in a hostile answer.
fn children<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> Option<Node<'a, 'i>> {
    children(node, name).next()
}

fn text<'a>(node: Node<'a, '_>, name: &'static str) -> &'a str {
    child(node, name)
        .and_then(|n| n.text())
        .unwrap_or_default()
        .trim()
}

fn time_of(node: Node) -> Option<Ms> {
    parse_utc(text(child(node, "time")?, "value"))
}

/// What is used of a pick. Read once, as any number of arrivals may name the same one.
struct Reading<'a> {
    code: &'a str,
    at: Ms,
    manual: bool,
}

/// None for a pick that is not of a station `known` accepts.
fn reading<'a>(pick: Node<'a, '_>, known: &impl Fn(&str) -> bool) -> Option<Reading<'a>> {
    let wave = child(pick, "waveformID")?;
    let code = wave.attribute("stationCode").unwrap_or_default();
    // GE is the network GFZ runs with BMKG and other partners
    if wave.attribute("networkCode") != Some("GE") || !known(code) {
        return None;
    }
    Some(Reading {
        code,
        at: time_of(pick)?,
        manual: text(pick, "evaluationMode") == "manual",
    })
}

/// Picks of the event closest in time, at stations `known` accepts. None when it is no QuakeML, like a page that says
/// that the service is down.
pub fn arrivals(xml: &str, quake_time: Ms, known: impl Fn(&str) -> bool) -> Option<Arrivals> {
    let doc = Document::parse(xml).ok()?;
    if doc.root_element().tag_name().name() != "quakeml" {
        return None;
    }
    let closest = all(doc.root(), "event")
        .filter_map(|event| {
            let origin = time_of(child(event, "origin")?)?;
            Some(((origin - quake_time).abs(), event))
        })
        .min_by_key(|(gap, _)| *gap);
    let Some((_, event)) = closest else {
        return Some(Arrivals::empty(ArrivalsState::None));
    };
    let by_id: BTreeMap<&str, Option<Reading>> = children(event, "pick")
        .filter_map(|pick| Some((pick.attribute("publicID")?, reading(pick, &known))))
        .collect();
    let mut picks: BTreeMap<&str, Pick> = BTreeMap::new();
    for arrival in children(event, "origin").flat_map(|origin| children(origin, "arrival")) {
        let Some(Some(&Reading { code, at, manual })) =
            by_id.get(text(arrival, "pickID")).map(Option::as_ref)
        else {
            continue;
        };
        let phase = text(arrival, "phase");
        let entry = picks.entry(code).or_insert_with(|| Pick {
            code: code.to_string(),
            p: None,
            s: None,
            manual: false,
        });
        let slot = match phase.chars().next() {
            Some('P' | 'p') => &mut entry.p,
            Some('S' | 's') => &mut entry.s,
            _ => continue,
        };
        *slot = Some(slot.map_or(at, |old| old.min(at)));
        entry.manual |= manual;
    }
    let mut picks: Vec<Pick> = picks.into_values().filter(|p| p.p.or(p.s).is_some()).collect();
    picks.sort_by_key(|p| p.p.or(p.s));
    let id = event
        .attribute("publicID")
        .and_then(|id| id.rsplit(['/', '=']).next());
    let state = if picks.is_empty() {
        ArrivalsState::None
    } else {
        ArrivalsState::Found
    };
    Some(Arrivals {
        state,
        gfz_id: id.map(str::to_string),
        picks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = include_str!("../tests/samples/gfz-bmg2026yrvr.xml");

    #[test]
    fn query_matches_the_quake() {
        let t = parse_utc("2026-12-18 07:06:48.236").unwrap();
        let url = query_url(t, -9.789, 121.372);
        assert!(url.ends_with("starttime=2026-12-18T07:06:03&endtime=2026-12-18T07:07:33&latitude=-9.79&longitude=121.37&maxradius=1.5"), "{url}");
    }

    #[test]
    fn picks_of_a_real_event() {
        let known = |code: &str| ["MMRI", "SOEI", "PLAI"].contains(&code);
        let a = arrivals(XML, parse_utc("2026-12-18 07:06:48.236").unwrap(), known).unwrap();
        assert_eq!(
            (a.state, a.gfz_id.as_deref()),
            (ArrivalsState::Found, Some("gfz2026yyvx"))
        );
        assert_eq!(a.picks.len(), 3);
        assert_eq!(
            (a.picks[0].code.as_str(), a.picks[0].p.map(format).as_deref()),
            ("MMRI", Some("2026-12-18T07:07:13.410Z"))
        );
        assert!(a.picks.is_sorted_by_key(|p| p.p.or(p.s)));
    }

    #[test]
    fn a_pick_named_over_and_over_is_read_once() {
        let pick = format!(
            "<pick publicID='p'>{}<time><value>2026-12-18T07:07:00Z</value></time>\
             <waveformID networkCode='GE' stationCode='MMRI'/></pick>",
            "<x/>".repeat(50_000)
        );
        let arrivals_of_it = "<arrival><pickID>p</pickID><phase>P</phase></arrival>".repeat(20_000);
        let xml = format!(
            "<quakeml><eventParameters><event>{pick}<origin><time><value>2026-12-18T07:06:48Z</value></time>\
             {arrivals_of_it}</origin></event></eventParameters></quakeml>"
        );
        let start = std::time::Instant::now();
        let a = arrivals(&xml, 0, |_| true).unwrap();
        assert!(start.elapsed().as_secs() < 3, "{:?}", start.elapsed());
        assert_eq!(a.picks.len(), 1);
    }

    #[test]
    fn unknown_stations_and_rubbish() {
        let a = arrivals(XML, 0, |_| false).unwrap();
        assert_eq!((a.state, a.picks.len()), (ArrivalsState::None, 0));
        assert!(arrivals("<html>", 0, |_| true).is_none());
        // a page like this can come with status 200, and says nothing about the quake
        let page = "<html><head><title>Maintenance</title></head><body>Back soon</body></html>";
        assert!(arrivals(page, 0, |_| true).is_none());
        let nothing =
            "<q:quakeml xmlns:q='http://quakeml.org/xmlns/quakeml/1.2'><eventParameters/></q:quakeml>";
        assert_eq!(
            arrivals(nothing, 0, |_| true),
            Some(Arrivals::empty(ArrivalsState::None))
        );
    }
}
