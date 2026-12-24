//! What can be looked at right now: without waiting for seconds, without a download, and without telling a stranger who
//! is signed in here. Icons and thumbnails ask here before they let the shell open anything.

use std::sync::{Arc, LazyLock};

use bex_core::{
    entry::Attrs,
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use windows::{
    Win32::{
        Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES},
        System::Com::Urlmon::{CoInternetCreateSecurityManager, URLZONE_TRUSTED},
    },
    core::PCWSTR,
};

use super::super::{
    error, pcwstr,
    places::{WindowsPlaces, drive_kind, remote_of},
};
use crate::{
    DriveKind, Places,
    hangs::{SilentServers, WaitsFor},
};

/// Icons and thumbnails share this: a server that is silent for one is silent for the other.
pub static SERVERS: LazyLock<SilentServers> = LazyLock::new(SilentServers::default);

/// What came of a look at an item.
#[derive(Debug)]
pub enum Look {
    /// It is there.
    Is(Attrs),
    /// It isn't there, or can't be looked at.
    Gone(Error),
    /// Its server didn't answer a moment ago, and wasn't asked again.
    Silent,
}

impl Look {
    /// Whether whatever else is asked about the item would only wait for its server.
    pub fn is_out_of_reach(&self) -> bool {
        match self {
            Self::Is(_) => false,
            Self::Gone(e) => e.kind() == ErrorKind::Offline,
            Self::Silent => true,
        }
    }
}

/// Whether it can take many seconds until something there answers: it is on another computer, or on a disc that may
/// have to spin up. Doesn't touch either.
fn is_far(path: &LocalPath) -> bool {
    matches!(
        drive_kind(&path.root()),
        DriveKind::Network | DriveKind::Optical
    )
}

/// The name of the computer, or of the drive for discs. All shares of a server are silent together.
fn server_of(path: &LocalPath) -> Arc<str> {
    let root = path.root();
    let share = remote_of(&root).unwrap_or(root);
    let name = match share.server() {
        Some(server) => server.display().to_lowercase(),
        None => share.display().to_lowercase(),
    };
    name.into()
}

/// Looks at an item. `None` if that can take long and there is no time to wait. Otherwise `waits` says meanwhile who
/// is being waited for.
pub fn look(path: &LocalPath, waits: Option<&WaitsFor>) -> Option<Look> {
    if !is_far(path) {
        return Some(match attributes(path) {
            Ok(attrs) => Look::Is(attrs),
            Err(e) => Look::Gone(e),
        });
    }
    let waits = waits?;
    let server = server_of(path);
    if SERVERS.contains(&server) {
        return Some(Look::Silent);
    }
    waits.server(server.clone());
    let result = attributes(path);
    waits.nobody();
    Some(match result {
        Ok(attrs) => {
            SERVERS.remove(&server);
            Look::Is(attrs)
        }
        Err(e) => {
            // A disc drive without a disc is "offline" as well, but says so at once.
            if e.kind() == ErrorKind::Offline && drive_kind(&path.root()) == DriveKind::Network {
                SERVERS.add(server);
            } else {
                SERVERS.remove(&server);
            }
            Look::Gone(e)
        }
    })
}

fn attributes(path: &LocalPath) -> Result<Attrs> {
    // SAFETY: the path ends with a zero.
    match unsafe { GetFileAttributesW(pcwstr(&path.to_win32())) } {
        INVALID_FILE_ATTRIBUTES => Err(error(windows::core::Error::from_thread())),
        bits => Ok(Attrs::from_windows(bits, 0)),
    }
}

/// Whether the icon of an item can't be had without downloading something: the item, or what a folder says about its
/// own look.
pub fn would_download(path: &LocalPath, attrs: Attrs) -> bool {
    let away = |path: LocalPath| attributes(&path).is_ok_and(Attrs::is_dehydrated);
    attrs.is_dehydrated()
        || attrs.contains(Attrs::DIRECTORY) && path.join("desktop.ini").is_some_and(away)
}

/// Whether this is the file of a shortcut. Such a file that leads to another one is a made-up one: Windows copies the
/// first when somebody makes a shortcut to it. Nobody can say where the shell ends up then, so it must not look.
pub fn is_shortcut(path: &LocalPath) -> bool {
    path.file_name()
        .is_some_and(|name| name.extension().eq_ignore_ascii_case(b"lnk"))
}

/// A text from Windows, with a zero at the end, as a path.
pub fn path_of(text: &[u16]) -> Option<LocalPath> {
    LocalPath::from_utf16(text.split(|&unit| unit == 0).next()?)
}

/// Whether looking at a file tells nobody outside who is signed in: it is on this computer, or on a server that Windows
/// counts as part of the company's network, or on one that this item or a drive is on as well.
pub fn is_trusted(file: &[u16], item: &LocalPath) -> bool {
    let is = |unit: u16, c: char| unit == c as u16 || c == '\\' && unit == '/' as u16;
    let server = file.len() > 2 && is(file[0], '\\') && is(file[1], '\\');
    let address = file.windows(3).any(|w| {
        is(w[0], ':') && w[1] == '/' as u16 && w[2] == '/' as u16 // http://, file://
    });
    if !server && !address {
        return true; // a drive letter: whoever mapped it is signed in there already
    }
    let server = |path: &LocalPath| Some(path.server()?.display().to_lowercase());
    if let Some(wanted) = path_of(file).as_ref().and_then(server) {
        let drives = WindowsPlaces
            .drives()
            .into_iter()
            .filter_map(|drive| drive.remote);
        if drives
            .chain([item.clone()])
            .any(|known| server(&known).as_ref() == Some(&wanted))
        {
            return true;
        }
    }
    let mut manager = None;
    let mut zone = u32::MAX;
    // SAFETY: the text ends with a zero, and the rest are variables of ours.
    unsafe {
        if CoInternetCreateSecurityManager(None, &mut manager, 0).is_err() {
            return false;
        }
        let Some(manager) = manager else { return false };
        if manager
            .MapUrlToZone(PCWSTR(file.as_ptr()), &mut zone, 0)
            .is_err()
        {
            return false;
        }
    }
    zone <= URLZONE_TRUSTED.0 as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::shell::apartment::{Apartment, Waker};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn unknown_servers_are_left_alone() {
        let _com = Apartment::enter(Waker::new());
        let here = LocalPath::parse(r"C:\a\b.lnk").unwrap();
        let there = LocalPath::parse(r"\\192.0.2.1\other\b.lnk").unwrap();
        assert!(is_trusted(&wide(r"C:\a.ico"), &here));
        assert!(!is_trusted(&wide(r"\\192.0.2.1\share\a.ico"), &here));
        assert!(!is_trusted(&wide("//192.0.2.1/share/a.ico"), &here));
        assert!(!is_trusted(&wide("http://192.0.2.1/a.ico"), &here));
        assert!(is_trusted(&wide(r"\\192.0.2.1\share\a.ico"), &there));
    }
}
