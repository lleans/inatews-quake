//! The JSON shapes of the answers, as described in `static/openapi.yaml`.

use std::collections::BTreeMap;
use std::ops::Not;

use serde::{Deserialize, Serialize};

use crate::time::{Ms, iso, iso_opt};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Quake {
    pub id: String,
    pub bmg_id: Option<String>,
    pub wib_ids: Vec<String>,
    #[serde(with = "iso")]
    pub time: Ms,
    pub lat: f64,
    pub lon: f64,
    pub depth: Option<f64>,
    pub mag: Option<f64>,
    pub place: String,
    pub place_lang: PlaceLang,
    pub reviewed: Option<bool>,
    pub phases: Option<u32>,
    pub felt: Option<String>,
    pub tsunami: Option<Tsunami>,
    #[serde(with = "iso")]
    pub first_seen: Ms,
    #[serde(with = "iso")]
    pub updated_at: Ms,
    /// BMKG has changed its first values. Only for the alerts, so not in the answers.
    #[serde(skip)]
    pub revised: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaceLang {
    En,
    Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tsunami {
    pub subject: String,
    pub headline: String,
    pub ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceState {
    Ok,
    Late,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub state: SourceState,
    #[serde(with = "iso_opt")]
    pub last_ok_at: Option<Ms>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuakeList<'a> {
    pub seq: u64,
    #[serde(with = "iso")]
    pub generated_at: Ms,
    #[serde(with = "iso_opt")]
    pub all_since: Option<Ms>,
    pub quakes: Vec<&'a Quake>,
    pub source: SourceStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    New,
    Update,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum LiveMessage<'a> {
    Hello {
        seq: u64,
        #[serde(with = "iso")]
        server_time: Ms,
        source: SourceStatus,
    },
    Quake {
        seq: u64,
        kind: ChangeKind,
        quake: &'a Quake,
        changed: &'a [&'static str],
    },
    Status {
        source: SourceStatus,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    pub wib_id: String,
    pub subject: String,
    pub headline: String,
    pub description: String,
    pub instructions: Vec<String>,
    pub area: String,
    pub potential: Option<String>,
    pub felt: Option<String>,
    #[serde(with = "iso_opt")]
    pub sent_at: Option<Ms>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationHistory {
    #[serde(with = "iso")]
    pub generated_at: Ms,
    pub quakes: Vec<HistoryQuake>,
    pub stations: BTreeMap<String, StationPast>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQuake {
    pub id: String,
    #[serde(with = "iso")]
    pub time: Ms,
    pub mag: Option<f64>,
    pub depth: Option<f64>,
    pub place: String,
    pub place_lang: PlaceLang,
    /// Whether `/v1/quakes/{id}` can open it.
    pub open: bool,
    /// Where the distances are from.
    #[serde(skip)]
    pub at: (f64, f64),
}

impl From<Quake> for HistoryQuake {
    fn from(quake: Quake) -> Self {
        Self {
            id: quake.id,
            time: quake.time,
            mag: quake.mag,
            depth: quake.depth,
            place: quake.place,
            place_lang: quake.place_lang,
            open: true,
            at: (quake.lat, quake.lon),
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationPast {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(skip_serializing_if = "Not::not")]
    pub doubtful: bool,
    pub readings: Vec<HistoryReading>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct HistoryReading {
    /// Index in `StationHistory::quakes`.
    pub quake: usize,
    pub mmi: Option<u8>,
    pub pga: Option<f64>,
    pub km: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TsunamiList<'a> {
    #[serde(with = "iso")]
    pub generated_at: Ms,
    pub events: Vec<TsunamiEvent<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TsunamiEvent<'a> {
    pub id: &'a str,
    pub quake_id: Option<&'a str>,
    pub state: TsunamiState,
    #[serde(with = "iso")]
    pub time: Ms,
    pub lat: f64,
    pub lon: f64,
    pub depth: Option<f64>,
    pub mag: Option<f64>,
    pub place: &'a str,
    pub place_lang: PlaceLang,
    pub messages: Vec<&'a TsunamiMessage>,
    pub open_gauges: Vec<OpenGauge>,
}

/// A tide gauge whose readings anyone can get, from IOC.
#[derive(Debug, PartialEq, Serialize)]
pub struct OpenGauge {
    pub code: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub sensors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TsunamiState {
    Active,
    Ended,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TsunamiMessage {
    pub wib_id: String,
    pub stage: String,
    #[serde(with = "iso_opt")]
    pub sent_at: Option<Ms>,
    pub headline: String,
    pub mag: Option<f64>,
    pub lat: f64,
    pub lon: f64,
    pub maps: TsunamiMaps,
    pub zones: Vec<TsunamiZone>,
    pub gauges: Vec<TsunamiGauge>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsunamiMaps {
    pub warning: Option<String>,
    pub arrival: Option<String>,
    pub height: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TsunamiZone {
    pub province: String,
    pub district: String,
    pub level: TsunamiLevel,
    #[serde(with = "iso_opt")]
    pub arrival_at: Option<Ms>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TsunamiLevel {
    Awas,
    Siaga,
    Waspada,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TsunamiGauge {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub height: f64,
    #[serde(with = "iso_opt")]
    pub at: Option<Ms>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuakeDetail {
    pub quake: Quake,
    pub alerts: Vec<Alert>,
    pub revisions: Vec<Revision>,
    pub felt: Vec<FeltPlace>,
    pub shaking: Vec<StationShaking>,
    pub focal: Option<Focal>,
    pub tensor: Option<MomentTensor>,
    pub images: Vec<DetailImage>,
    pub narrative_html: Option<String>,
    /// None while it is not known which there are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seismographs: Option<Seismographs>,
    /// Present (and true) only when some file could not be fetched, or the seismographs are not known yet, so a gap may
    /// be ours, not BMKG's.
    #[serde(skip_serializing_if = "Not::not")]
    pub incomplete: bool,
}

/// The seismographs around a quake, the nearest first, and the networks of those that give public data.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Seismographs {
    pub stations: Vec<Seismograph>,
    pub networks: BTreeMap<String, Network>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Seismograph {
    /// `AU.XMI`, or `CMJI` for a station that only BMKG has.
    pub code: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// As its network publishes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elevation: Option<f64>,
    pub public_data: bool,
    /// Which of its instruments to ask for. Only with public data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Network {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    #[serde(with = "iso")]
    pub at: Ms,
    pub minutes_after: f64,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub depth: Option<f64>,
    pub phases: Option<u32>,
    pub mag_type: Option<String>,
    pub mag: Option<f64>,
    pub mag_count: Option<u32>,
    pub manual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeltPlace {
    pub lo: u8,
    pub hi: u8,
    pub places: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationShaking {
    pub code: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub km: f64,
    pub mmi: Option<u8>,
    pub pga_ew: Option<f64>,
    pub pga_ns: Option<f64>,
    pub pga_ud: Option<f64>,
    pub site: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NodalPlane {
    pub strike: f64,
    pub dip: f64,
    pub rake: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Focal {
    pub np1: NodalPlane,
    pub np2: NodalPlane,
    pub mw: Option<f64>,
    pub depth: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MomentTensor {
    pub np1: NodalPlane,
    pub np2: NodalPlane,
    pub mw: Option<f64>,
    pub depth: Option<f64>,
    pub stations: Option<u32>,
    pub exponent: i32,
    pub mrr: f64,
    pub mtt: f64,
    pub mpp: f64,
    pub mrt: f64,
    pub mrp: f64,
    pub mtp: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetailImage {
    pub kind: &'static str,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArrivalsState {
    Found,
    None,
    Skipped,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Arrivals {
    pub state: ArrivalsState,
    pub gfz_id: Option<String>,
    pub picks: Vec<Pick>,
}

impl Arrivals {
    /// An answer without picks.
    pub fn empty(state: ArrivalsState) -> Self {
        Self {
            state,
            gfz_id: None,
            picks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pick {
    pub code: String,
    #[serde(with = "iso_opt")]
    pub p: Option<Ms>,
    #[serde(with = "iso_opt")]
    pub s: Option<Ms>,
    pub manual: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Station {
    pub code: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Its place is probably wrong.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub doubtful: bool,
}

#[derive(Serialize, Deserialize)]
pub struct StationList {
    pub stations: Vec<Station>,
}

#[derive(Serialize)]
pub struct Health {
    pub ok: bool,
    pub source: SourceStatus,
    pub lists: Lists,
    pub clients: usize,
    pub seq: u64,
}

/// When each list of stations was last read, or found unchanged.
#[derive(Debug, PartialEq, Serialize)]
pub struct Lists {
    /// BMKG's own file.
    #[serde(with = "iso_opt")]
    pub stations: Option<Ms>,
    #[serde(with = "iso_opt")]
    pub registry: Option<Ms>,
    #[serde(with = "iso_opt")]
    pub seismographs: Option<Ms>,
    #[serde(with = "iso_opt")]
    pub streams: Option<Ms>,
    #[serde(with = "iso_opt")]
    pub gauges: Option<Ms>,
}
