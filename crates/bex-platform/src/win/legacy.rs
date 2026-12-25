//! See [`crate::legacy`].

use bex_core::{
    entry::Time,
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use windows::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, FILETIME, SYSTEMTIME},
    Globalization::GetOEMCP,
    Storage::FileSystem::*,
    System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
        TzSpecificLocalTimeToSystemTimeEx,
    },
};

use super::{
    error,
    file_ops::{is_taken, why_refused},
    pcwstr,
};
use crate::legacy::LocalTime;

pub fn local_to_utc(local: LocalTime) -> Option<Time> {
    let local = SYSTEMTIME {
        wYear: local.year,
        wMonth: local.month.into(),
        wDay: local.day.into(),
        wHour: local.hour.into(),
        wMinute: local.minute.into(),
        wSecond: local.second.into(),
        ..Default::default()
    };
    let (mut utc, mut time) = (SYSTEMTIME::default(), FILETIME::default());
    // SAFETY: reads one structure of ours and fills others. Without a zone it is the one of this computer.
    unsafe {
        TzSpecificLocalTimeToSystemTimeEx(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut time).ok()?;
    }
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Some(Time::from_filetime(i64::try_from(ticks).ok()?))
}

pub fn utc_to_local(time: Time) -> Option<LocalTime> {
    if !time.is_known() {
        return None;
    }
    let ticks = time.filetime() as u64;
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: reads structures of ours and fills others.
    unsafe {
        FileTimeToSystemTime(&time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
    }
    Some(LocalTime {
        year: local.wYear,
        month: local.wMonth as u8,
        day: local.wDay as u8,
        hour: local.wHour as u8,
        minute: local.wMinute as u8,
        second: local.wSecond as u8,
    })
}

pub fn oem_code_page() -> u16 {
    // SAFETY: takes and gives nothing but a number.
    let page = unsafe { GetOEMCP() };
    page as u16 // 65001, for UTF-8, is the largest
}

pub fn set_hidden(path: &LocalPath, hidden: bool) -> Result<()> {
    let path = path.to_win32();
    // SAFETY: `path` ends with a zero and lives until both calls return.
    unsafe {
        let now = GetFileAttributesW(pcwstr(&path));
        if now == INVALID_FILE_ATTRIBUTES {
            return Err(error(windows::core::Error::from_thread()));
        }
        let wanted = if hidden {
            now | FILE_ATTRIBUTE_HIDDEN.0
        } else {
            now & !FILE_ATTRIBUTE_HIDDEN.0
        };
        if wanted == now {
            return Ok(());
        }
        SetFileAttributesW(pcwstr(&path), FILE_FLAGS_AND_ATTRIBUTES(wanted)).map_err(error)
    }
}

pub fn move_new(from: &LocalPath, to: &LocalPath) -> Result<()> {
    let (old, new) = (from.to_win32(), to.to_win32());
    // SAFETY: both paths end with a zero and live until the call returns. Without flags nothing is replaced, and a
    // target on another volume is refused.
    unsafe { MoveFileExW(pcwstr(&old), pcwstr(&new), MOVE_FILE_FLAGS(0)) }.map_err(|e| match error(
        e,
    ) {
        e if e.kind() == ErrorKind::AccessDenied && is_taken(from, to) => {
            Error::from_windows(ERROR_ALREADY_EXISTS.0)
        }
        e => why_refused(e, from, to),
    })
}
