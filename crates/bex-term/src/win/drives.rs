//! Drive letters of shares.

use bex_core::path::LocalPath;
use windows::{
    Win32::{
        Foundation::{NO_ERROR, WIN32_ERROR},
        NetworkManagement::WNet::{NET_CONNECT_FLAGS, WNetCancelConnection2W, WNetGetConnectionW},
        Storage::FileSystem::GetLogicalDrives,
    },
    core::{PCWSTR, PWSTR},
};

use super::wide;

/// The letters in use, one bit for each.
pub fn letters() -> u32 {
    // SAFETY: takes nothing and returns a number.
    unsafe { GetLogicalDrives() }
}

/// Removes a drive letter if it stands for that share and nobody uses it.
pub fn take_back(letter: char, share: &LocalPath) {
    let name = wide(&format!("{letter}:"));
    let name = PCWSTR(name.as_ptr());
    let mut buffer = [0; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the name ends with a zero, and the buffer is as long as it says.
    let found = unsafe { WNetGetConnectionW(name, Some(PWSTR(buffer.as_mut_ptr())), &mut length) };
    if found != NO_ERROR {
        return; // the shell has done it
    }
    let units = buffer.split(|unit| *unit == 0).next().unwrap_or_default();
    let same = LocalPath::from_utf16(units).is_some_and(|other| other.is_same(share));
    if !same {
        return;
    }
    // SAFETY: the name ends with a zero. Without force, Windows refuses while files on the drive are open.
    let done: WIN32_ERROR = unsafe { WNetCancelConnection2W(name, NET_CONNECT_FLAGS(0), false) };
    if done != NO_ERROR {
        log::info!("the drive letter of a terminal stays: error {}", done.0);
    }
}
