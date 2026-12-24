//! Times without a time zone.

use bex_core::Time;
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime},
};

/// A date and time as the clocks here show it: year, month, day, hour, minute, second.
pub fn from_local((year, month, day, hour, minute, second): (u16, u8, u8, u8, u8, u8)) -> Time {
    let local = SYSTEMTIME {
        wYear: year,
        wMonth: month.into(),
        wDay: day.into(),
        wHour: hour.into(),
        wMinute: minute.into(),
        wSecond: second.into(),
        ..SYSTEMTIME::default()
    };
    let mut utc = SYSTEMTIME::default();
    let mut time = FILETIME::default();
    // SAFETY: structures that live until the calls return. Impossible dates are refused with an error.
    let done = unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc)
            .and_then(|()| SystemTimeToFileTime(&utc, &mut time))
    };
    match done {
        Ok(()) => {
            let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
            Time::from_filetime(ticks as i64)
        }
        Err(_) => Time::UNKNOWN,
    }
}
