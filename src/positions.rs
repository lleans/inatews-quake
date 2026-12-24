//! Stations that BMKG's station file (`sensor_seismic.json`, last changed in 2022) puts in the wrong place.
//! A fixed table on purpose: a bad file can never move a marker.

use crate::model::Station;

#[expect(clippy::approx_constant, reason = "-3.14 is a latitude")]
const CORRECT: [(&str, f64, f64); 34] = [
    // 15 to 46 km off. GFZ, which runs these with BMKG, publishes these positions.
    ("BBJI", -7.4626, 107.65),
    ("BNDI", -4.5224, 129.9045),
    ("PLAI", -8.8275, 117.7765),
    // 10 to 380 km off, five with the wrong sign for the latitude. These are the positions in BMKG's reviewed station
    // lists, which fit the distances to the quake printed there and the place names. Compared on 2026-12-23.
    ("ARMI", -5.775, 134.219),
    ("BBCI", 1.158, 121.436),
    ("BESM", 4.152, 96.325),
    ("BLSM", -3.14, 102.807),
    ("BOSM", -4.859, 104.021),
    ("DBNFM", -8.424, 118.595),
    ("GESM", 4.842, 96.128),
    ("GHMI", -0.356, 127.88),
    ("GUJM", -7.172, 111.203),
    ("KGCM", 0.64, 122.852),
    ("LHSM", -4.178, 103.574),
    ("LISM", 4.479, 96.787),
    ("LLSM", -5.6, 104.809),
    ("LPCM", -3.501, 119.538),
    ("LPSM", -1.708, 100.72),
    ("MTSM", -4.479, 103.506),
    ("NBMI", -3.851, 126.7),
    ("PKCI", -4.351, 122.344),
    ("PLSM", 1.54, 99.646),
    ("POCI", -1.42, 120.657),
    ("PWJI", -8.022, 111.804),
    ("RKCM", -2.94, 121.581),
    ("RMSM", -2.623, 102.762),
    ("RRSI", 0.841, 100.346),
    ("SIJM", -7.41, 112.761),
    ("SISM", 4.608, 96.729),
    ("SLSM", -0.831, 100.653),
    ("TBMCM", 0.714, 124.59),
    ("TMSM", -2.7, 101.446),
    ("UKCM", -3.857, 122.043),
    ("WKCM", -3.826, 121.299),
];

pub fn corrected(station: Station) -> Station {
    match CORRECT.iter().find(|(code, ..)| *code == station.code) {
        Some(&(_, lat, lon)) => Station { lat, lon, ..station },
        None => station,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feeds::stations;

    #[test]
    fn wrong_positions_are_corrected_and_others_kept() {
        let list = stations(include_bytes!("../tests/samples/sensor_seismic.json")).unwrap();
        let at = |code: &str| {
            let s = list.iter().find(|s| s.code == code).unwrap();
            (s.lat, s.lon)
        };
        // the latitude had the wrong sign
        assert_eq!(at("LPSM"), (-1.708, 100.72));
        assert_eq!(at("SLSM"), (-0.831, 100.653));
        assert_eq!(at("RRSI"), (0.841, 100.346));
        assert_eq!(at("TBMCM"), (0.714, 124.59));
        assert_eq!(at("GHMI"), (-0.356, 127.88));
        // GFZ's position
        assert_eq!(at("BBJI"), (-7.4626, 107.65));
        assert_eq!(at("TMSM"), (-2.7, 101.446));
        // as in BMKG's file
        assert_eq!(at("AAI"), (-3.6871, 128.1943));
        for (code, lat, lon) in CORRECT {
            assert_eq!(at(code), (lat, lon), "{code} is in BMKG's file");
        }
    }

    #[test]
    fn a_list_stored_before_a_correction_is_corrected_too() {
        let station = |lat| Station {
            code: "LPSM".into(),
            name: "Lengayang Sumatera Barat".into(),
            lat,
            lon: 100.7199,
        };
        let once = corrected(station(1.7081));
        assert_eq!((once.lat, once.lon), (-1.708, 100.72));
        assert_eq!(corrected(once).lat, -1.708);
    }
}
