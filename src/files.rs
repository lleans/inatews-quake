//! Reading the files BMKG publishes per quake, and the felt text of its alerts.

use serde_json::Value;

use crate::history::{Shaken, StationReport};
use crate::model::{FeltPlace, Focal, MomentTensor, NodalPlane, Revision, StationShaking};
use crate::parse::{decode, is_bmg_id, leading_num, non_empty, num, roman, round, short_place, squeeze};
use crate::time::{Ms, parse_utc, parse_wib};
use crate::towns::km;

/// `history.<bmgId>.txt`: one line per calculation, oldest first.
pub fn revisions(body: &[u8]) -> Vec<Revision> {
    decode(body)
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('|').map(str::trim);
            let mut next = || cells.next().unwrap_or_default();
            Some(Revision {
                at: parse_utc(next())?,
                minutes_after: num(next())?,
                lat: num(next()),
                lon: num(next()),
                depth: num(next()),
                phases: next().parse().ok(),
                mag_type: non_empty(next().to_string()),
                mag: num(next()),
                mag_count: next().parse().ok(),
                manual: next() == "M",
            })
        })
        .collect()
}

/// `IV-V Saburaijua, III Kota Kupang`: groups by level, strongest first.
/// A part with no level joins the one before it.
pub fn felt_places(text: &str) -> Vec<FeltPlace> {
    let mut rows: Vec<FeltPlace> = Vec::new();
    let mut last: Option<(u8, u8)> = None;
    for part in text.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let (level, place) = match felt_part(part) {
            Some((level, place)) => (level, place),
            None => match last {
                Some(level) => (level, part),
                None => continue,
            },
        };
        last = Some(level);
        match rows.iter_mut().find(|r| (r.lo, r.hi) == level) {
            Some(row) => row.places.push(place.to_string()),
            None => rows.push(FeltPlace {
                lo: level.0,
                hi: level.1,
                places: vec![place.to_string()],
            }),
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse((r.hi, r.lo)));
    rows
}

/// `II - III Warungkondang`, `IV-V MMI Bima` or `III Cianjur`.
fn felt_part(part: &str) -> Option<((u8, u8), &str)> {
    let numeral = |text: &str| text.find(|c| !matches!(c, 'I' | 'V' | 'X')).unwrap_or(text.len());
    let (first, rest) = part.split_at_checked(numeral(part))?;
    let lo = roman(first)?;
    let after = rest.trim_start();
    let range = after.strip_prefix(['-', '–']).map(str::trim_start);
    let (hi, rest) = match range {
        Some(text) => {
            let (second, rest) = text.split_at_checked(numeral(text))?;
            (roman(second)?, rest)
        }
        None => (lo, rest),
    };
    // the level must end at a space, or "Ibu" would read as level I
    let place = rest.strip_prefix(char::is_whitespace)?.trim_start();
    let place = place.strip_prefix("MMI ").unwrap_or(place).trim();
    (!place.is_empty()).then_some(((lo, hi), place))
}

/// `_rev/stationlist_MMI.txt`: Latin-1, pipe separated. Strongest peak acceleration first.
/// Columns: No, IdSta, Stasiun, Lat, Lon, km, MMI, PGA EW, NS, UD, Site.
/// `quake` is where the distances are from. BMKG's own are not: for a great quake they go to the nearest part of the
/// fault, for others at times from an earlier position.
pub fn station_shaking(body: &[u8], quake: (f64, f64)) -> Vec<StationShaking> {
    let mut out: Vec<StationShaking> = decode(body)
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('|').map(str::trim).skip(1);
            let mut next = || cells.next();
            next()?.parse::<u32>().ok()?;
            let code = non_empty(next()?.to_string())?;
            let name = squeeze(next()?)
                .replace(" ,", ",")
                .replace(", ", ",")
                .replace(',', ", ");
            let (lat, lon) = (num(next()?)?, num(next()?)?);
            next()?;
            Some(StationShaking {
                code,
                name,
                lat,
                lon,
                km: round(km(quake, (lat, lon)), 1),
                // BMKG writes "X+" for anything stronger than X
                mmi: roman(next()?.trim_end_matches('+')),
                pga_ew: num(next()?),
                pga_ns: num(next()?),
                pga_ud: num(next()?),
                site: non_empty(next()?.to_string()),
            })
        })
        .collect();
    out.sort_by(|a, b| peak(b).total_cmp(&peak(a)));
    out
}

fn peak(s: &StationShaking) -> f64 {
    strongest(s).unwrap_or(0.0)
}

fn strongest(s: &StationShaking) -> Option<f64> {
    [s.pga_ew, s.pga_ns, s.pga_ud]
        .into_iter()
        .flatten()
        .reduce(f64::max)
}

const MONTHS: [&str; 12] = [
    "Januari",
    "Februari",
    "Maret",
    "April",
    "Mei",
    "Juni",
    "Juli",
    "Agustus",
    "September",
    "Oktober",
    "November",
    "Desember",
];

/// The same file with its heading, for the station history. None when either part is unreadable.
/// `Gempabumi 08 Desember 2026, jam  08: 3:46 WIB, Mag:5.3, Lat:8.26°LS, Long:116.69°BT, Kedalaman:10 Km, 31 km ...`
pub fn station_report(body: &[u8]) -> Option<StationReport> {
    let text = decode(body);
    let heading = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("Gempabumi ") && line.contains("WIB"))?;
    let mut parts = heading.splitn(7, ',').map(str::trim);
    let mut next = || parts.next();

    let mut date = next()?.split_whitespace().skip(1);
    let (day, month, year) = (date.next()?, date.next()?, date.next()?);
    let month = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(month))? + 1;
    let clock: String = next()?.trim_start_matches("jam").split_whitespace().collect();
    let time = parse_wib(&format!("{day}-{month}-{year}"), &clock)?;

    let value = |part: &str| leading_num(part.split_once(':')?.1);
    let mag = value(next()?);
    let mut degrees = |negative: &str| {
        let part = next()?;
        value(part).map(|v| if part.ends_with(negative) { -v } else { v })
    };
    let (lat, lon) = (degrees("LS")?, degrees("BB")?);
    let depth = value(next()?);
    let place = next().unwrap_or_default();

    let stations: Vec<Shaken> = station_shaking(body, (lat, lon))
        .into_iter()
        .map(|s| Shaken {
            mmi: s.mmi,
            pga: strongest(&s),
            lat: s.lat,
            lon: s.lon,
            code: s.code,
            name: s.name,
        })
        .collect();
    (!stations.is_empty()).then(|| StationReport {
        time,
        lat,
        lon,
        mag: mag.map(|v| round(v, 1)),
        depth: depth.map(|v| round(v, 1)),
        // some end in a remark for BMKG's own software: "::source:SPK"
        place: short_place(squeeze(place.split("::").next().unwrap_or_default())),
        stations,
    })
}

/// `<wibId>_focal.json`. The second value is the inner id it names, which links the two id systems.
/// BMKG also publishes files where every value is null.
pub fn focal(body: &[u8]) -> (Option<Focal>, Option<String>) {
    let Ok(file) = serde_json::from_slice::<Value>(body) else {
        return (None, None);
    };
    // angles are strings, the rest are numbers
    let number = |value: Option<&Value>| match value {
        Some(Value::String(s)) => num(s),
        Some(value) => value.as_f64(),
        None => None,
    };
    let plane = |name: &str, n: u8| {
        let np = file.get(name)?;
        let angle = |key: &str| number(np.get(format!("{key}{n}")));
        Some(NodalPlane {
            strike: angle("strike")?,
            dip: angle("dip")?,
            rake: angle("rake")?,
        })
    };
    let focal = plane("np1", 1).zip(plane("np2", 2)).map(|(np1, np2)| Focal {
        np1,
        np2,
        mw: number(file.get("mw")).map(|v| round(v, 2)),
        depth: number(file.get("focaldepth")),
    });
    let id = file
        .get("seiscomp_id")
        .and_then(Value::as_str)
        .filter(|id| is_bmg_id(id));
    (focal, id.map(str::to_string))
}

/// The number after `label`, looking from the start of `text`.
fn after(text: &str, label: &str) -> Option<f64> {
    let rest = text.split_once(label)?.1.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e')))
        .unwrap_or(rest.len());
    num(rest.get(..end)?)
}

/// When and where the quake of a moment tensor struck, by its own line `OT:18/12/2026 07:06:48UTC Lat:-9.85 Lon:121.36`.
pub fn tensor_origin(body: &[u8]) -> Option<(Ms, f64, f64)> {
    let text = decode(body);
    let (date, rest) = text.split_once("OT:")?.1.trim_start().split_once(' ')?;
    let (day, month_year) = date.split_once('/')?;
    let (month, year) = month_year.split_once('/')?;
    let time = parse_utc(&format!("{year}-{month}-{day} {}", rest.split_once("UTC")?.0))?;
    Some((time, after(rest, "Lat:")?, after(rest, "Lon:")?))
}

/// `mt.<bmgId>.txt`. None for the empty files BMKG also serves, and when any component is missing.
pub fn moment_tensor(body: &[u8]) -> Option<MomentTensor> {
    let text = decode(body);
    let plane = |label: &str| {
        let t = text.split_once(label)?.1;
        Some(NodalPlane {
            strike: after(t, "Strike=")?,
            dip: after(t, "Dip=")?,
            rake: after(t, "Rake=")?,
        })
    };
    let get = |label: &str| after(&text, label);
    let tensor = MomentTensor {
        np1: plane("NP1:")?,
        np2: plane("NP2:")?,
        mw: get(" M:"),
        depth: get("Depth:"),
        stations: get("No. of sta:").map(|v| v as u32),
        exponent: get("Scale 10**")? as i32,
        mrr: get("Mrr=")?,
        mtt: get("Mtt=")?,
        mpp: get("Mpp=")?,
        mrt: get("Mrt=")?,
        mrp: get("Mrp=")?,
        mtp: get("Mtp=")?,
    };
    let parts = [
        tensor.mrr, tensor.mtt, tensor.mpp, tensor.mrt, tensor.mrp, tensor.mtp,
    ];
    parts.iter().any(|v| *v != 0.0).then_some(tensor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::format;

    #[test]
    fn history_of_a_large_revision() {
        let rows = revisions(include_bytes!("../tests/samples/history.bmg2026yrvr.txt"));
        assert_eq!(rows.len(), 38);
        assert_eq!(
            (rows[0].mag, rows[0].mag_type.as_deref(), rows[0].manual),
            (None, None, false)
        );
        assert_eq!(
            (rows[1].mag, rows[1].mag_count, rows[1].minutes_after),
            (Some(6.39), Some(13), 1.55)
        );
        assert_eq!(format(rows[0].at), "2026-12-18T07:08:24.000Z");
        assert!(rows.last().unwrap().manual);
        assert!(revisions(b"").is_empty());
        assert!(revisions(b"<html>\n|||\n2026-12-10 11:56:56").is_empty());
    }

    #[test]
    fn felt_text_is_grouped_strongest_first() {
        let rows = felt_places("II - III Warungkondang, II Cilaku, II Cipanas, III Cianjur");
        let short: Vec<_> = rows.iter().map(|r| (r.lo, r.hi, r.places.join("+"))).collect();
        assert_eq!(
            short,
            [
                (3, 3, "Cianjur".into()),
                (2, 3, "Warungkondang".into()),
                (2, 2, "Cilaku+Cipanas".into())
            ]
        );
    }

    #[test]
    fn felt_text_oddities() {
        let rows = felt_places("IV–V MMI Bima, Dompu; III Kota Kupang,, II");
        assert_eq!(
            rows[0],
            FeltPlace {
                lo: 4,
                hi: 5,
                places: vec!["Bima".into(), "Dompu".into()]
            }
        );
        assert_eq!(rows[1].places, ["Kota Kupang", "II"]);
        assert!(felt_places("Ibu, Xanadu").is_empty());
        assert!(felt_places("").is_empty());
        assert!(felt_places("IIII Bima").is_empty());
    }

    #[test]
    fn station_list_headings() {
        let heading = |body: &[u8]| {
            let r = station_report(body).unwrap();
            (format(r.time), r.lat, r.lon, r.mag, r.depth, r.place)
        };
        assert_eq!(
            heading(include_bytes!(
                "../tests/samples/20261208080640_stationlist_MMI.txt"
            )),
            (
                "2026-12-08T01:03:46.000Z".into(),
                -8.26,
                116.69,
                Some(5.3),
                Some(10.0),
                "31 km BaratLaut PULAUPANJANG-NTB".into()
            )
        );
        // UTF-8, and a clock with two spaces: "20: 7: 3"
        assert_eq!(
            heading(include_bytes!(
                "../tests/samples/20240225200703_stationlist_MMI.txt"
            )),
            (
                "2024-02-25T13:07:03.000Z".into(),
                -7.61,
                105.9,
                Some(5.7),
                Some(10.0),
                "Pusat gempa berada di laut 85 km BaratDaya Bayah".into()
            )
        );
        for broken in [
            "",
            "<html>",
            "Gempabumi 08 Desember 2026, jam 25:00:00 WIB, Mag:5",
        ] {
            assert!(station_report(broken.as_bytes()).is_none());
        }
        let north = "Gempabumi 01 Mei 2026, jam 01: 2: 3 WIB, Mag:6.25, Lat:1.2\u{b0}LU, Long:170.1\u{b0}BB, \
                     Kedalaman:9 Km, di laut, 9 km utara Tes ::source:SPK\n|1|TST|Tes|1.0|2.0|3|IV|1|2|3||";
        let r = station_report(north.as_bytes()).unwrap();
        assert_eq!((r.lat, r.lon, r.mag), (1.2, -170.1, Some(6.3)));
        assert_eq!(r.place, "di laut, 9 km utara Tes");
    }

    #[test]
    fn the_strongest_reading_has_an_intensity() {
        let raw = include_bytes!("../tests/samples/20250919011950_stationlist_MMI.txt");
        let first = &station_shaking(raw, (-3.47, 135.49))[0];
        // published as "X+", with "nan" for the horizontal directions
        assert_eq!(
            (first.code.as_str(), first.mmi, first.pga_ew),
            ("UWNPI", Some(10), None)
        );
        assert_eq!(station_report(raw).unwrap().stations[0].pga, Some(735.2675));
    }

    #[test]
    fn latin1_station_list() {
        let raw = include_bytes!("../tests/samples/20261208080640_stationlist_MMI.txt");
        // the byte 0xB0 is "°" in Latin-1 and invalid in UTF-8
        assert!(raw.contains(&0xB0));
        let rows = station_shaking(raw, (-8.26, 116.69));
        assert_eq!(rows.len(), 33);
        let first = &rows[0];
        assert_eq!(
            (first.code.as_str(), first.mmi, first.pga_ns, first.km),
            ("WLTFM", Some(4), Some(39.0148), 33.0)
        );
        assert_eq!(first.name, "Wanasaba, Nusa Tenggara Barat");
        let bayan = rows.iter().find(|r| r.code == "BYLI").unwrap();
        assert_eq!(
            (bayan.name.as_str(), bayan.site.as_deref()),
            ("Bayan, Lombok Utara", Some("C"))
        );
        assert_eq!(rows.iter().find(|r| r.code == "USFM").unwrap().site, None);
        assert!(station_shaking(b"", (0.0, 0.0)).is_empty());
    }

    #[test]
    fn focal_files_in_all_three_shapes() {
        let (f, id) = focal(include_bytes!("../tests/samples/20261218140942_focal.json"));
        let f = f.unwrap();
        assert_eq!(
            (f.mw, f.depth, id.as_deref()),
            (Some(5.96), Some(101.0), Some("bmg2026yrvr"))
        );
        assert!((f.np2.rake - 43.68).abs() < 0.01);
        let (empty, id) = focal(include_bytes!("../tests/samples/20261118114412_focal.json"));
        assert_eq!((empty, id.as_deref()), (None, Some("bmg2026wovu")));
        assert_eq!(focal(b""), (None, None));
        assert_eq!(focal(br#"{"seiscomp_id":"../../x"}"#), (None, None));
    }

    #[test]
    fn moment_tensor_text() {
        let t = moment_tensor(include_bytes!("../tests/samples/mt.bmg2026yrvr.txt")).unwrap();
        assert_eq!((t.np1.strike, t.np2.strike, t.np2.rake), (165.9, 268.4, 43.7));
        assert_eq!(
            (t.exponent, t.mw, t.depth, t.stations),
            (17, Some(6.0), Some(101.0), Some(37))
        );
        assert_eq!(
            (t.mrr, t.mtt, t.mpp, t.mrt, t.mrp, t.mtp),
            (2.76, -3.02, 0.26, -5.73, -2.05, 6.34)
        );
        assert_eq!(moment_tensor(b""), None);
        assert_eq!(moment_tensor(b"<Error/>"), None);
        let origin = |text: &[u8]| tensor_origin(text).map(|(time, lat, lon)| (format(time), lat, lon));
        assert_eq!(
            origin(include_bytes!("../tests/samples/mt.bmg2026yrvr.txt")),
            Some(("2026-12-18T07:06:48.000Z".into(), -9.85, 121.36))
        );
        for bad in [
            "",
            "OT:",
            "OT:18/12/2026 07:06:48UTC Lat:-9.85",
            "OT:18/12 07:06:48UTC Lat:1 Lon:2",
        ] {
            assert_eq!(origin(bad.as_bytes()), None, "{bad}");
        }
    }
}
