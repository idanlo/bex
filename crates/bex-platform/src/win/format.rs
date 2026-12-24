//! Numbers, sizes and dates in the person's own format.
//!
//! The format is read anew on every call, which costs less than a microsecond, so a change in Windows' settings needs
//! no handling here.

use bex_core::entry::Time;
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Globalization::*,
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
        UI::Shell::{StrFormatByteSizeW, StrFormatKBSizeW},
    },
    core::{PCWSTR, PWSTR},
};

use super::{pcwstr, text};
use crate::Format;

/// Text as Explorer writes it.
pub struct WindowsFormat;

/// The person's locale with their own changes to it.
const USER: PCWSTR = PCWSTR::null();

/// Long enough for every format a person can set.
const ROOM: usize = 160;

impl Format for WindowsFormat {
    fn size_in_kb(&self, bytes: u64) -> String {
        // Windows rounds up by adding 1,023, and shows a negative size if that overflows.
        let bytes = bytes.min(i64::MAX as u64 - 1023) as i64;
        let mut buffer = [0; ROOM];
        // SAFETY: the buffer's length is passed along.
        unsafe { StrFormatKBSizeW(bytes, &mut buffer) };
        text(&buffer)
    }

    fn size(&self, bytes: u64) -> String {
        let mut buffer = [0; ROOM];
        // SAFETY: the buffer's length is passed along.
        unsafe { StrFormatByteSizeW(bytes.min(i64::MAX as u64) as i64, &mut buffer) };
        text(&buffer)
    }

    fn number(&self, number: u64) -> String {
        let digits: Vec<u16> = number.to_string().encode_utf16().chain([0]).collect();
        let (mut point, mut comma) = (locale(LOCALE_SDECIMAL), locale(LOCALE_STHOUSAND));
        let format = NUMBERFMTW {
            NumDigits: 0,
            LeadingZero: 1,
            Grouping: grouping(&text(&locale(LOCALE_SGROUPING))),
            lpDecimalSep: PWSTR(point.as_mut_ptr()),
            lpThousandSep: PWSTR(comma.as_mut_ptr()),
            NegativeOrder: 1,
        };
        let mut buffer = [0; ROOM];
        // SAFETY: `digits` and both separators end with a zero, and live until the call returns.
        let length = unsafe {
            GetNumberFormatEx(USER, 0, pcwstr(&digits), Some(&format), Some(&mut buffer))
        };
        if length > 0 {
            text(&buffer)
        } else {
            number.to_string()
        }
    }

    fn date_time(&self, time: Time) -> String {
        let Some(local) = local(time) else {
            return String::new();
        };
        format!("{} {}", date(&local), time_of_day(&local))
    }

    fn date(&self, time: Time) -> String {
        local(time).map(|local| date(&local)).unwrap_or_default()
    }

    fn time(&self, time: Time) -> String {
        local(time)
            .map(|local| time_of_day(&local))
            .unwrap_or_default()
    }
}

/// Date and time where the person is, with daylight saving time as it was on that day.
fn local(time: Time) -> Option<SYSTEMTIME> {
    if !time.is_known() {
        return None;
    }
    let ticks = time.filetime();
    let ticks = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: structures of ours, only used during the calls.
    unsafe {
        FileTimeToSystemTime(&ticks, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
    }
    Some(local)
}

fn date(at: &SYSTEMTIME) -> String {
    let mut buffer = [0; ROOM];
    // SAFETY: the buffer's length is passed along. No format of our own means the person's short date.
    unsafe {
        GetDateFormatEx(
            USER,
            DATE_SHORTDATE,
            Some(at),
            PCWSTR::null(),
            Some(&mut buffer),
            PCWSTR::null(),
        )
    };
    text(&buffer)
}

fn time_of_day(at: &SYSTEMTIME) -> String {
    // Explorer shows the "short time" of Windows' settings. `TIME_NOSECONDS` would be the long one without seconds,
    // which is something else once a person has changed either.
    let format = locale(LOCALE_SSHORTTIME);
    let mut buffer = [0; ROOM];
    // SAFETY: `format` ends with a zero, and the buffer's length is passed along.
    unsafe {
        GetTimeFormatEx(
            USER,
            TIME_FORMAT_FLAGS(0),
            Some(at),
            pcwstr(&format),
            Some(&mut buffer),
        )
    };
    text(&buffer)
}

/// One of the person's settings, ending with a zero. Empty if Windows doesn't know it.
fn locale(what: u32) -> [u16; 81] {
    let mut buffer = [0; 81]; // the longest that Windows allows is 80
    // SAFETY: the buffer's length is passed along.
    unsafe { GetLocaleInfoEx(USER, what, Some(&mut buffer[..80])) };
    buffer
}

/// Turns `3;0` into 3 and `3;2;0` into 32, the two ways Windows writes the same thing.
fn grouping(text: &str) -> u32 {
    let digits = text
        .split(';')
        .filter_map(|part| part.trim().parse::<u32>().ok());
    let repeats = text.trim_end().ends_with(";0");
    let number = digits
        .filter(|&d| (1..=9).contains(&d))
        .fold(0, |all, digit| all * 10 + digit);
    if repeats { number } else { number * 10 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups() {
        assert_eq!(["3;0", "3;2;0", "3", "0"].map(grouping), [3, 32, 30, 0]);
    }
}
