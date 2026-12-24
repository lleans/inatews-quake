//! Time as Unix milliseconds, and the date formats BMKG uses. UTC unless a name says WIB (UTC+7).

pub type Ms = i64;

pub const SECOND: Ms = 1_000;
pub const MINUTE: Ms = 60 * SECOND;
pub const HOUR: Ms = 60 * MINUTE;
pub const DAY: Ms = 24 * HOUR;
const WIB: Ms = 7 * HOUR;

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, doy - (153 * mp + 2) / 5 + 1)
}

/// `[year, month, day]` and `[hour, minute, second]`, or None when the date does not exist.
fn instant([year, month, day]: [i64; 3], [h, m, s]: [i64; 3]) -> Option<Ms> {
    let clock_ok = (0..24).contains(&h) && (0..60).contains(&m) && (0..=60).contains(&s);
    if !(1900..=2200).contains(&year) || !clock_ok {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if civil_from_days(days) != (year, month, day) {
        return None;
    }
    Some(days * DAY + h * HOUR + m * MINUTE + s * SECOND)
}

/// Exactly three unsigned numbers separated by `sep`.
fn three(text: &str, sep: char) -> Option<[i64; 3]> {
    let mut parts = text.trim().split(sep).map(|p| {
        let digits = !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit());
        if digits { p.parse::<i64>().ok() } else { None }
    });
    let out = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(out)
}

/// `2026-12-23 08:59:33.723673`, also with `T` and `Z`. The fraction has 0 to 6 digits.
pub fn parse_utc(text: &str) -> Option<Ms> {
    let text = text.trim().trim_end_matches('Z');
    let (date, clock) = text.split_once([' ', 'T'])?;
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms: String = fraction.chars().chain("000".chars()).take(3).collect();
    Some(instant(three(date, '-')?, three(clock, ':')?)? + ms.parse::<Ms>().ok()?)
}

/// `22-12-26` and `16:30:16 WIB`. Inside tsunami messages also `22-12-2026` or `2026-12-22`, and `16:30`.
pub fn parse_wib(date: &str, clock: &str) -> Option<Ms> {
    let date = match three(date, '-')? {
        [year, month, day] if year >= 1000 => [year, month, day],
        [day, month, year] if year < 100 => [year + 2000, month, day],
        [day, month, year] => [year, month, day],
    };
    let clock = clock.trim().trim_end_matches("WIB").trim();
    let seconds = if clock.matches(':').count() == 1 {
        ":00"
    } else {
        ""
    };
    Some(instant(date, three(&format!("{clock}{seconds}"), ':')?)? - WIB)
}

/// An alert id: `20261222163258`.
pub fn parse_wib_id(id: &str) -> Option<Ms> {
    let part = |from: usize, to: usize| id.get(from..to)?.parse::<i64>().ok();
    let date = [part(0, 4)?, part(4, 6)?, part(6, 8)?];
    Some(instant(date, [part(8, 10)?, part(10, 12)?, part(12, 14)?])? - WIB)
}

/// `22/12/2026 16:32:58WIB`.
pub fn parse_wib_sent(text: &str) -> Option<Ms> {
    let (date, clock) = text.trim().split_once(' ')?;
    parse_wib(&date.replace('/', "-"), clock)
}

/// `2026-12-23T08:59:33.723Z`
pub fn format(ms: Ms) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(DAY));
    let rest = ms.rem_euclid(DAY);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / HOUR,
        rest / MINUTE % 60,
        rest / SECOND % 60,
        rest % SECOND
    )
}

/// Serde: milliseconds in memory, ISO 8601 in JSON.
pub mod iso {
    use super::{Ms, format};
    use serde::Serializer;

    pub fn serialize<S: Serializer>(ms: &Ms, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format(*ms))
    }
}

/// The same for a time that may be missing.
pub mod iso_opt {
    use super::{Ms, format, parse_utc};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(ms: &Option<Ms>, s: S) -> Result<S::Ok, S::Error> {
        match ms {
            Some(ms) => s.serialize_str(&format(*ms)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Ms>, D::Error> {
        Ok(Option::<String>::deserialize(d)?.and_then(|text| parse_utc(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_with_any_fraction_length() {
        let base = parse_utc("2026-12-23 08:59:33").unwrap();
        assert_eq!(format(base), "2026-12-23T08:59:33.000Z");
        assert_eq!(parse_utc("2026-12-23 08:59:33.7"), Some(base + 700));
        assert_eq!(parse_utc("2026-12-23 08:59:33.723673"), Some(base + 723));
        assert_eq!(parse_utc("2026-12-23T08:59:33.723Z"), Some(base + 723));
    }

    #[test]
    fn wib_is_seven_hours_ahead_and_can_change_the_day() {
        let t = parse_wib("23-12-26", "05:52:10 WIB").unwrap();
        assert_eq!(format(t), "2026-12-22T22:52:10.000Z");
        assert_eq!(parse_wib_sent("23/12/2026 05:52:10WIB"), Some(t));
        for (date, clock) in [
            ("23-12-2026", "05:52 WIB"),
            ("2026-12-23", "05:52"),
            ("2026-12-23", "05:52:00"),
        ] {
            assert_eq!(parse_wib(date, clock), Some(t - 10 * SECOND), "{date} {clock}");
        }
        let new_year = parse_wib("01-01-27", "00:30:00 WIB").unwrap();
        assert_eq!(format(new_year), "2026-12-31T17:30:00.000Z");
    }

    #[test]
    fn rejects_nonsense() {
        for bad in [
            "",
            "2026-13-01 00:00:00",
            "2026-02-30 00:00:00",
            "2026-12-23",
            "2026-12-23 25:00:00",
            "2026-12-23 08:59",
            "abcd-ef-gh 00:00:00",
            "2026-12-23 08:59:33.7x",
            "-1-1-1 0:0:0",
        ] {
            assert_eq!(parse_utc(bad), None, "{bad}");
        }
        assert_eq!(parse_wib("32-12-26", "00:00:00 WIB"), None);
        assert_eq!(parse_wib("", ""), None);
        assert_eq!(parse_wib("22-12-26", "16"), None);
        assert_eq!(parse_wib_sent("yesterday"), None);
    }

    #[test]
    fn leap_day_round_trips() {
        assert_eq!(
            format(parse_utc("2028-02-29 12:00:00").unwrap()),
            "2028-02-29T12:00:00.000Z"
        );
        assert_eq!(parse_utc("2027-02-29 12:00:00"), None);
    }
}
