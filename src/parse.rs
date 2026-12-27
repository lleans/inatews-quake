//! Small helpers for reading the text of others, where every number is a string and may be missing.

/// A finite number, or None.
pub fn num(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The number at the start of `10 Km` or `5.35 LS`.
pub fn leading_num(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(text.len());
    num(text.get(..end)?)
}

pub fn round(value: f64, decimals: i32) -> f64 {
    let scale = 10f64.powi(decimals);
    // + 0.0 turns -0.0 into 0.0
    (value * scale).round() / scale + 0.0
}

/// A position, rounded. None when it is not on earth.
pub fn on_earth(lat: f64, lon: f64, decimals: i32) -> Option<(f64, f64)> {
    let is = (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon);
    is.then(|| (round(lat, decimals), round(lon, decimals)))
}

/// Runs of whitespace become one space, and so do underscores, which some lists have in its place.
pub fn squeeze(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c == '_');
    words.filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

pub fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The parts of "Alor Selatan ,Alor, NTT".
pub fn parts(text: &str) -> impl Iterator<Item = String> {
    text.split(',').map(squeeze).filter(|part| !part.is_empty())
}

/// The words of a name in small letters, to compare names by.
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_lowercase())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// The code of a network, a station or an instrument. Pages put them into addresses, so this is strict.
pub fn is_code(text: &str) -> bool {
    (1..=8).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The longest place name. BMKG's are under 100 characters, and pages take these names apart.
const MAX_PLACE: usize = 200;

/// `text` cut to the longest a place name may be.
pub fn short_place(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(MAX_PLACE) {
        text.truncate(end);
    }
    text
}

/// BMKG's text files are Latin-1, where every byte is the code point with the same number. Those from before
/// 2026 are UTF-8.
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

const ROMAN: [&str; 12] = [
    "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII",
];

/// MMI level 1 to 12 from its Roman numeral.
pub fn roman(text: &str) -> Option<u8> {
    let at = ROMAN.iter().position(|r| *r == text)?;
    u8::try_from(at + 1).ok()
}

/// BMKG's inner id: `bmg`, the year, then lowercase letters. Ids go into upstream URLs, so this is strict.
pub fn is_bmg_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("bmg") else {
        return false;
    };
    let Some((year, letters)) = rest.split_at_checked(4) else {
        return false;
    };
    year.bytes().all(|b| b.is_ascii_digit())
        && (4..=6).contains(&letters.len())
        && letters.bytes().all(|b| b.is_ascii_lowercase())
}

/// BMKG's alert id: 14 digits, `YYYYMMDDhhmmss` in WIB.
pub fn is_wib_id(id: &str) -> bool {
    id.len() == 14 && id.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_text() {
        assert_eq!(num(" 2.159787 "), Some(2.159787));
        assert_eq!(
            (num(""), num("NaN"), num("inf"), num("4,5")),
            (None, None, None, None)
        );
        assert_eq!(leading_num("10 Km"), Some(10.0));
        assert_eq!(leading_num("5.35 LS"), Some(5.35));
        assert_eq!(leading_num("Km"), None);
        assert_eq!(round(-0.0001, 2).to_string(), "0");
    }

    #[test]
    fn ids_are_strict() {
        assert!(is_bmg_id("bmg2026yrvr"));
        for bad in [
            "",
            "bmg",
            "bmg2026",
            "bmg2026yrv",
            "bmg2026YRVR",
            "bmg2026yrvr/",
            "bmg2026../x",
            "bmg2026yrvr%00",
            "xbmg2026yrvr",
            "bmg20é6yrvr",
            "bmg2026yrvrabc",
        ] {
            assert!(!is_bmg_id(bad), "{bad}");
        }
        assert!(is_wib_id("20261208080640"));
        for bad in [
            "",
            "2026120808064",
            "202612080806400",
            "2026120808064a",
            "pacwave_20241030090400",
            "٢٠٢٦١٢٠",
        ] {
            assert!(!is_wib_id(bad), "{bad}");
        }
    }

    #[test]
    fn roman_and_latin1() {
        assert_eq!(
            (roman("I"), roman("VIII"), roman("XII"), roman("IIII"), roman("")),
            (Some(1), Some(8), Some(12), None, None)
        );
        assert_eq!(decode(&[b'8', 0xB0]), "8°");
        assert_eq!(decode("8°".as_bytes()), "8°");
    }

    #[test]
    fn place_names_are_cut_between_characters() {
        assert_eq!(short_place("Banda Sea".into()), "Banda Sea");
        assert_eq!(short_place("é".repeat(MAX_PLACE)), "é".repeat(MAX_PLACE));
        assert_eq!(short_place("é".repeat(5000)), "é".repeat(MAX_PLACE));
    }

    #[test]
    fn positions_are_on_earth() {
        assert_eq!(on_earth(-7.123456, 112.98765, 3), Some((-7.123, 112.988)));
        assert_eq!(on_earth(-90.0, 180.0, 4), Some((-90.0, 180.0)));
        for (lat, lon) in [(90.1, 0.0), (0.0, -180.1), (f64::NAN, 0.0), (0.0, f64::INFINITY)] {
            assert_eq!(on_earth(lat, lon, 3), None, "{lat} {lon}");
        }
    }

    #[test]
    fn names_and_codes_of_stations() {
        let parts = |text| parts(text).collect::<Vec<_>>();
        assert_eq!(
            parts(" Alor  Selatan ,Alor,, NTT"),
            ["Alor Selatan", "Alor", "NTT"]
        );
        assert!(parts(" , ").is_empty());
        assert_eq!(squeeze(" Lombrum_Manus__Is  PG_"), "Lombrum Manus Is PG");
        assert_eq!(
            words("BPBD Kota Baubau, (Sultra)"),
            ["bpbd", "kota", "baubau", "sultra"]
        );
        assert!(["IA", "RTJN", "00", "prs", "TBSSI"].into_iter().all(is_code));
        assert!(
            !["", "A.B", "a b", "../x", "é", "123456789"]
                .into_iter()
                .any(is_code)
        );
    }
}
