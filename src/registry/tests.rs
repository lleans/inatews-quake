use std::io::Write;

use flate2::Compression;
use flate2::write::DeflateEncoder;

use super::*;
use crate::time::DAY;

/// Cut from ISC's file of 26 December 2026: BMKG's network, and every station of another one with a code of BMKG's.
pub const SAMPLE: &[u8] = include_bytes!("../../tests/samples/station_csv.zip");

fn now() -> Ms {
    parse_utc("2026-12-26 10:00:00").unwrap()
}

fn read(pieces: impl Iterator<Item = Vec<u8>>, now: Ms) -> Result<Entries, Bad> {
    let mut reader = Reader::new(now);
    for piece in pieces {
        reader.read(&piece)?;
    }
    reader.finish()
}

fn whole(zip: &[u8]) -> Result<Entries, Bad> {
    read(std::iter::once(zip.to_vec()), now())
}

fn zip(table: &str) -> Vec<u8> {
    let mut packed = DeflateEncoder::new(Vec::new(), Compression::default());
    packed.write_all(table.as_bytes()).unwrap();
    // version, flags, method, time and date, checksum and two sizes, length of the name and of the extra field
    let heading = [
        b"PK\x03\x04\x14\0\0\0\x08\0".as_slice(),
        &[0; 16],
        &[1, 0, 2, 0],
        b"nxx",
    ]
    .concat();
    [heading, packed.finish().unwrap()].concat()
}

const ROW: &str =
    "IA,TOTSI,  -1.0000, 121.0000,  830,,,     2022-10-01T00:00:00Z,,Station Type MR, Toili, Sulawesi\n";

#[test]
fn bmkgs_network_and_no_other() {
    let all = whole(SAMPLE).unwrap();
    assert_eq!(all.len(), 572);
    let at = |code: &str| (all[code].lat, all[code].lon);
    assert_eq!(at("CGJI"), (-6.6134, 105.69));
    assert_eq!(all["CGJI"].name, "Cigeulis, Java");
    assert_eq!(all["AAFM"].name, "Alor Selatan, Alor, NTT");
    assert_eq!(all["AAFM"].since, parse_utc("2020-10-01 00:00:00").unwrap());
    // the same codes in networks elsewhere: Italy, Afghanistan, ...
    let box_of_indonesia = |e: &Entry| (-12.0..8.0).contains(&e.lat) && (94.0..142.0).contains(&e.lon);
    assert!(all.values().all(box_of_indonesia));
}

#[test]
fn a_file_in_pieces_of_any_size_says_the_same() {
    let expected = whole(SAMPLE).unwrap();
    for size in [1, 2, 7, 1000, 16_384] {
        let pieces = SAMPLE.chunks(size).map(<[u8]>::to_vec);
        assert_eq!(read(pieces, now()).as_ref(), Ok(&expected), "{size}");
    }
}

#[test]
fn a_file_cut_off_anywhere_is_refused() {
    let zip = zip(&ROW.repeat(3));
    assert_eq!(whole(&zip).unwrap().len(), 1);
    for end in 0..zip.len() {
        assert_eq!(whole(&zip[..end]), Err(Bad::Unreadable), "{end} of {}", zip.len());
    }
    // the packed table ends 98 bytes before the end of the file, where its list of contents begins
    assert_eq!(whole(&SAMPLE[..SAMPLE.len() / 2]), Err(Bad::Unreadable));
    assert!(whole(&SAMPLE[..SAMPLE.len() - 60]).is_ok());
}

#[test]
fn a_damaged_file_never_panics() {
    let zip = zip(&ROW.repeat(3));
    for at in 0..zip.len() {
        for bit in 0..8 {
            let mut damaged = zip.clone();
            damaged[at] ^= 1 << bit;
            let _ = whole(&damaged); // whatever it says
        }
    }
    for body in [
        b"<html>503</html>".repeat(9),
        vec![0; 5000],
        b"PK\x03\x04".repeat(50),
    ] {
        assert_eq!(whole(&body), Err(Bad::Unreadable));
    }
}

#[test]
fn a_table_without_end_is_refused() {
    let long_line = format!("{}\n{ROW}", "x".repeat(70_000));
    assert_eq!(whole(&zip(&long_line)), Err(Bad::Unreadable));
    // 70 MB of one line, and of many
    let line = zip(&"x".repeat(70_000_000));
    assert!(line.len() < 100_000);
    assert_eq!(whole(&line), Err(Bad::Unreadable));
    assert_eq!(whole(&zip(&"x\n".repeat(35_000_000))), Err(Bad::Unreadable));
}

#[test]
fn rows_that_say_nothing_are_left_out() {
    let rows = |rows: &str| whole(&zip(rows)).map(|all| all.into_keys().collect::<Vec<_>>());
    assert_eq!(rows(ROW), Ok(vec!["TOTSI".to_string()]));
    for (from, to) in [
        ("IA,", "GE,"),
        ("IA,", "IAX,"),
        ("TOTSI", "<b>"),
        ("TOTSI", ""),
        ("-1.0000", "-91.000"),
        ("121.0000", "NaN"),
        ("2022-10-01T00:00:00Z", ""),
        ("Z,,", "Z,2023-01-01T00:00:00Z,"),
    ] {
        assert_eq!(rows(&ROW.replacen(from, to, 1)), Err(Bad::NoRecords), "{to}");
    }
    assert_eq!(rows(""), Err(Bad::NoRecords));
}

#[test]
fn a_row_without_a_name_ends_early() {
    let short = ROW.replace(",Station Type MR, Toili, Sulawesi", "");
    assert_eq!(whole(&zip(&short)).unwrap()["TOTSI"].name, "");
}

#[test]
fn the_place_where_a_station_is_now() {
    let moved = ROW
        .replace("-1.0000", "-1.5000")
        .replace("2022-10-01", "2024-10-01");
    let ends_later = ROW.replace("Z,,", "Z,2030-01-01T00:00:00Z,");
    let lat = |rows: &[&str], now| {
        let one = std::iter::once(zip(&rows.concat()));
        read(one, now).map(|all| all["TOTSI"].lat)
    };
    assert_eq!(lat(&[ROW, &moved], now()), Ok(-1.5));
    assert_eq!(lat(&[&moved, ROW], now()), Ok(-1.5));
    assert_eq!(lat(&[&ends_later], now()), Ok(-1.0));
    assert_eq!(lat(&[&ends_later], now() + 1500 * DAY), Err(Bad::NoRecords));
}

#[test]
fn names_without_what_is_no_name() {
    for (site, name) in [
        ("Station Cigeulis, Java", "Cigeulis, Java"),
        (
            "Station Type A,Kombeng,Kutai Timur,Kalimantan Timur",
            "Kombeng, Kutai Timur, Kalimantan Timur",
        ),
        (
            "Station Type MR, Alor Selatan, Alor, NTT",
            "Alor Selatan, Alor, NTT",
        ),
        ("Station Type B ,Gemawang", "Gemawang"),
        ("Type A Seram", "Seram"),
        ("Badung,Bali,Indonesia", "Badung, Bali, Indonesia"),
        ("Station Type A", ""),
        ("", ""),
    ] {
        assert_eq!(named(site), name, "{site}");
    }
    assert_eq!(named(&"é".repeat(3000)).chars().count(), 200);
}
