//! Windows' own windows for connecting to shares, and the end of a connection.

use std::ptr::null_mut;

use bex_core::{
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_ASSIGNED, ERROR_SUCCESS, WIN32_ERROR},
        NetworkManagement::WNet::{
            CONNECT_INTERACTIVE, CONNECT_PROMPT, CONNECT_UPDATE_PROFILE, NETRESOURCEW,
            RESOURCETYPE_ANY, RESOURCETYPE_DISK, WNetAddConnection3W, WNetCancelConnection2W,
            WNetConnectionDialog,
        },
        Storage::FileSystem::GetLogicalDrives,
        UI::WindowsAndMessaging::SetForegroundWindow,
    },
    core::{PCWSTR, PWSTR},
};

use super::{
    super::{pcwstr, places},
    items::{window, window_or_none},
};
use crate::Owner;

/// Asks for a user name and a password in Windows' own window, and connects with them. Windows checks them, and asks
/// again if they are wrong.
pub fn sign_in(owner: Owner, place: &LocalPath) -> Result<()> {
    let root = place.root();
    let drive = root.drive_letter();
    let share = if drive.is_some() {
        places::remote_of(&root).ok_or_else(Error::unsupported)?
    } else {
        root
    };
    // The list of shares of a server is read through this one.
    let kind = if share.is_server() {
        RESOURCETYPE_ANY
    } else {
        RESOURCETYPE_DISK
    };
    let mut remote = share.display().into_owned();
    if share.is_server() {
        remote.push_str(r"\IPC$");
    }
    // SAFETY: only returns a number.
    let letters = unsafe { GetLogicalDrives() };
    // A letter that is there works again as soon as its server knows who we are. One that isn't has to be connected.
    let missing = drive.filter(|&letter| letters >> (letter as u32 - 'A' as u32) & 1 == 0);
    let mut local = missing.map(|letter| wide(&format!("{letter}:")));
    let mut remote = wide(&remote);
    let resource = NETRESOURCEW {
        dwType: kind,
        lpLocalName: PWSTR(local.as_mut().map_or(null_mut(), |name| name.as_mut_ptr())),
        lpRemoteName: PWSTR(remote.as_mut_ptr()),
        ..Default::default()
    };
    // SAFETY: the texts end with a zero, or there is none, and live until the call returns.
    let result = unsafe {
        WNetAddConnection3W(
            window_or_none(owner),
            &resource,
            PCWSTR::null(),
            PCWSTR::null(),
            CONNECT_INTERACTIVE | CONNECT_PROMPT,
        )
    };
    back_to(owner);
    match result {
        ERROR_ALREADY_ASSIGNED => Ok(()),
        result => done(result),
    }
}

/// Windows' own "Map network drive".
pub fn map_drive(owner: Owner) -> Result<()> {
    /// The window was closed without mapping anything.
    const CLOSED: WIN32_ERROR = WIN32_ERROR(u32::MAX);
    // SAFETY: shows a window, and returns when it is closed.
    let result = unsafe { WNetConnectionDialog(window(owner), RESOURCETYPE_DISK.0) };
    back_to(owner);
    match result {
        CLOSED => Err(Error::new(ErrorKind::Cancelled)),
        result => done(result),
    }
}

/// Ends the connection of a drive letter, also for the next time somebody signs in.
pub fn disconnect(drive: &LocalPath, anyway: bool) -> Result<()> {
    let letter = drive.drive_letter().ok_or_else(Error::unsupported)?;
    let name = wide(&format!("{letter}:"));
    // SAFETY: the text ends with a zero and lives until the call returns.
    done(unsafe { WNetCancelConnection2W(pcwstr(&name), CONNECT_UPDATE_PROFILE, anyway) })
}

/// Windows' window belongs to another thread than ours, and when it closes the desktop gets the keyboard instead of Bex:
/// what is typed next would open something there.
pub fn back_to(owner: Owner) {
    if let Some(window) = window_or_none(owner) {
        // SAFETY: only names the window. If it is gone by now, nothing happens.
        let _ = unsafe { SetForegroundWindow(window) };
    }
}

fn done(result: WIN32_ERROR) -> Result<()> {
    match result {
        ERROR_SUCCESS => Ok(()),
        WIN32_ERROR(code) => Err(Error::from_windows(code)),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
