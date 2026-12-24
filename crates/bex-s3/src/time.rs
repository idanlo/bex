//! The three ways S3 writes a time.

use bex_core::entry::{Time, civil_from_days};

/// Seconds since 1970, now.
pub(crate) fn now() -> i64 {
    Time::now().unix_seconds().unwrap_or(0)
}

/// `20261224T081500Z`, for signatures.
pub(crate) fn amz_date(seconds: i64) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    let (hour, minute, second) = (of_day / 3600, of_day / 60 % 60, of_day % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// Days since 1970 of a day in the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    // Counted in 400-year cycles that start on 1 March, so the leap day is the last day of a year.
    let year = year - (month <= 2) as i64;
    let (cycle, year) = (year.div_euclid(400), year.rem_euclid(400));
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    cycle * 146_097 + year * 365 + year / 4 - year / 100 + day_of_year - 719_468
}

fn seconds(date: (i64, i64, i64), time: &str) -> Option<i64> {
    let (year, month, day) = date;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1601..=9999).contains(&year) {
        return None;
    }
    let mut parts = time.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (parts.next()??, parts.next()??, parts.next()??);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(days(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// `2026-12-24T08:15:00.000Z`, as in listings and in the files of the AWS CLI, or with `+00:00` for the `Z`.
pub(crate) fn from_iso(text: &str) -> Option<i64> {
    let (date, time) = text.trim().split_once('T')?;
    let mut parts = date.split('-').map(|part| part.parse::<i64>().ok());
    let date = (parts.next()??, parts.next()??, parts.next()??);
    let end = time.find(|c: char| !c.is_ascii_digit() && c != ':')?;
    let zone = time[end..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone.as_bytes() {
        b"Z" | b"UTC" => 0,
        [sign @ (b'+' | b'-'), rest @ ..] => {
            let digits: String = rest
                .iter()
                .filter(|b| b.is_ascii_digit())
                .map(|&b| b as char)
                .collect();
            let number: i64 = digits.parse().ok()?;
            let minutes = number / 100 * 60 + number % 100;
            if *sign == b'+' { minutes } else { -minutes }
        }
        _ => return None,
    };
    Some(seconds(date, &time[..end])? - offset * 60)
}

/// `Thu, 24 Dec 2026 08:15:00 GMT`, as in headers.
pub(crate) fn from_http(text: &str) -> Option<i64> {
    const MONTHS: &str = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let mut parts = text.split_once(',')?.1.split_ascii_whitespace();
    let day = parts.next()?.parse().ok()?;
    let month = parts.next().filter(|m| m.len() == 3)?;
    let month = MONTHS.find(month).filter(|at| at % 3 == 0)? as i64 / 3 + 1;
    let year = parts.next()?.parse().ok()?;
    seconds((year, month, day), parts.next()?)
}

/// A time in any of the forms, for an entry.
pub(crate) fn parse(text: &str) -> Time {
    let seconds = from_iso(text).or_else(|| from_http(text));
    seconds.map_or(Time::UNKNOWN, |s| Time::from_unix(s, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_servers_send() {
        assert_eq!(from_iso("2026-12-24T08:15:00.000Z"), Some(1_798_100_100));
        assert_eq!(from_iso("2026-12-24T08:15:00Z"), Some(1_798_100_100));
        assert_eq!(from_iso("2026-12-24T10:15:00+02:00"), Some(1_798_100_100));
        assert_eq!(from_iso("2026-12-24T08:15:00+00:00"), Some(1_798_100_100));
        assert_eq!(from_iso("2026-12-24T03:45:00.5-0430"), Some(1_798_100_100));
        assert_eq!(
            from_http("Thu, 24 Dec 2026 08:15:00 GMT"),
            Some(1_798_100_100)
        );
        assert_eq!(from_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(from_iso("2000-02-29T00:00:00Z"), Some(951_782_400));
        for bad in [
            "",
            "T",
            "2026-12-24",
            "2026-13-01T00:00:00Z",
            "2026-12-24T08:15",
            "x-y-zT1:2:3Z",
            "Thu, 24 Xyz 2026 08:15:00 GMT",
            "Thu, 24 anF 2026 08:15:00 GMT",
        ] {
            assert_eq!(from_iso(bad).or_else(|| from_http(bad)), None, "{bad}");
        }
    }

    #[test]
    fn there_and_back() {
        for seconds in (0..4_000_000_000i64).step_by(40_000_003) {
            let text = amz_date(seconds);
            let iso = format!(
                "{}-{}-{}T{}:{}:{}Z",
                &text[..4],
                &text[4..6],
                &text[6..8],
                &text[9..11],
                &text[11..13],
                &text[13..15]
            );
            assert_eq!(from_iso(&iso), Some(seconds), "{text}");
        }
    }
}
