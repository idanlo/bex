//! The Recycle Bin as File Explorer shows it. Putting things in it is the business of
//! [`file_operation`](super::super::file_operation).

use bex_core::error::{Error, ErrorKind, Result};
use windows::{
    Win32::UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
    core::{PCWSTR, w},
};

use super::{super::error, connect::back_to, items::window_or_none};
use crate::Owner;

/// Opens it in File Explorer. It has no path, so no program that opens folders in Explorer's place is asked, Bex among
/// them (windows-shell.md, "Folders from other programs").
pub fn open() -> Result<()> {
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: we want to know whether it worked. NO_UI: the message about it is ours.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: w!("shell:RecycleBinFolder"),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the text is a constant, and Windows is told the size of the structure.
    unsafe { ShellExecuteExW(&mut info) }.map_err(error)
}

/// Deletes what is in the bins of all drives, after Windows has asked, and returns when that is done.
pub fn empty(owner: Owner) -> Result<()> {
    let mut held = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a structure of ours, which knows its size. Without a path it is about all drives.
    let known = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut held) };
    // Windows calls that "Catastrophic failure".
    if known.is_ok() && { held.i64NumItems } == 0 {
        return Err(Error::new(ErrorKind::NotFound));
    }
    // SAFETY: only names the window. Without flags Windows asks, shows how far it is, and plays its sound.
    let result = unsafe { SHEmptyRecycleBinW(window_or_none(owner), PCWSTR::null(), 0) };
    back_to(owner);
    result.map_err(error)
}
