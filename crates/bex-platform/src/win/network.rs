//! Shares that have a drive letter, also those that Windows remembers and has not connected.
//!
//! Windows connects them when somebody signs in, and gives up if there is no network or no VPN yet. The letter doesn't
//! exist then, for no program, until somebody connects the drive. Explorer shows it all the same and connects it when
//! it is opened, and so do we.

use std::{
    collections::BTreeMap,
    ptr::null_mut,
    sync::{Arc, OnceLock},
};

use bex_core::{
    error::{Error, Result},
    path::LocalPath,
};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_ASSIGNED, ERROR_BAD_PROVIDER, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR,
        },
        NetworkManagement::WNet::{
            NET_CONNECT_FLAGS, NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection2W,
        },
        Storage::FileSystem::GetLogicalDrives,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    },
    core::{PCWSTR, PWSTR},
};

use super::{events, pcwstr, text};

/// Whether a drive letter exists. Quick: Windows has them all in one number.
pub fn is_there(letter: char) -> bool {
    // SAFETY: only returns a number.
    let letters = unsafe { GetLogicalDrives() };
    letter.is_ascii_uppercase() && letters >> (letter as u32 - 'A' as u32) & 1 == 1
}

/// The share that Windows remembers for a letter, connected or not. Quick: asks no server.
pub fn remembered(letter: char) -> Option<LocalPath> {
    LocalPath::parse(&setting(letter, "RemotePath")?)
}

/// The name that a share was given in Explorer, or by the administrator who hands out the drives.
pub fn label_of(share: &LocalPath) -> Option<String> {
    const SHARES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2";
    let key = format!(r"{SHARES}\{}", share.display().replace('\\', "#"));
    let label = registry_text(&key, "_LabelFromReg")?;
    let label = label.trim();
    (!label.is_empty()).then(|| label.into())
}

/// Connects the drive a path is on, if Windows remembers it and it isn't connected. `Ok` if there is nothing to do,
/// also for a letter that nobody knows: what is done next says so.
///
/// **Blocks**, for up to a minute if the server doesn't answer. Only for what the person has opened, so that Bex doesn't
/// call servers by itself.
pub fn connect_drive_of(path: &LocalPath) -> Result<()> {
    /// Reading a folder and watching it start together. One attempt answers all who come while it lasts.
    static ATTEMPTS: Mutex<BTreeMap<char, Arc<OnceLock<Result<()>>>>> = Mutex::new(BTreeMap::new());

    let Some(letter) = path.drive_letter().filter(|&letter| !is_there(letter)) else {
        return Ok(());
    };
    let Some(share) = setting(letter, "RemotePath") else {
        return Ok(());
    };
    let attempt = ATTEMPTS.lock().entry(letter).or_default().clone();
    let result = attempt.get_or_init(|| connect(letter, &share)).clone();
    let mut attempts = ATTEMPTS.lock();
    if attempts
        .get(&letter)
        .is_some_and(|now| Arc::ptr_eq(now, &attempt))
    {
        attempts.remove(&letter);
    }
    result
}

/// The way Windows does it when somebody signs in: with the name and the password it has for the server.
fn connect(letter: char, share: &str) -> Result<()> {
    if is_there(letter) {
        return Ok(()); // the attempt before this one has just ended
    }
    log::info!("connecting {letter}:");
    let user = setting(letter, "UserName").filter(|user| !user.is_empty());
    let user = user.map(|user| wide(&user));
    let user = user.as_ref().map_or(PCWSTR::null(), |user| pcwstr(user));
    let (mut local, mut remote) = (wide(&format!("{letter}:")), wide(share));
    let mut add = |provider: *mut u16| {
        let resource = NETRESOURCEW {
            dwType: RESOURCETYPE_DISK,
            lpLocalName: PWSTR(local.as_mut_ptr()),
            lpRemoteName: PWSTR(remote.as_mut_ptr()),
            lpProvider: PWSTR(provider),
            ..Default::default()
        };
        // SAFETY: all texts end with a zero, or there is none, and live until the call returns. Without flags Windows
        // asks the person nothing, and what it remembers about the drive stays as it is.
        unsafe { WNetAddConnection2W(&resource, PCWSTR::null(), user, NET_CONNECT_FLAGS(0)) }
    };
    // Knowing whose share it is saves asking everybody else when its server is gone.
    let provider = setting(letter, "ProviderName").filter(|name| !name.is_empty());
    let result = match provider.map(|name| wide(&name)) {
        Some(mut name) => match add(name.as_mut_ptr()) {
            ERROR_BAD_PROVIDER => add(null_mut()),
            result => result,
        },
        None => add(null_mut()),
    };
    match result {
        ERROR_SUCCESS | ERROR_ALREADY_ASSIGNED => {
            events::drives_changed();
            Ok(())
        }
        WIN32_ERROR(code) => {
            let error = Error::from_windows(code);
            log::warn!("{letter}: is not connected: {error}");
            Err(error)
        }
    }
}

/// What Windows remembers about a letter.
fn setting(letter: char, name: &str) -> Option<String> {
    registry_text(&format!(r"Network\{letter}"), name)
}

/// A text among the settings of this person.
fn registry_text(key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut buffer = vec![0u16; 512];
    loop {
        let mut size = size_of_val(&buffer[..]) as u32;
        // SAFETY: both texts end with a zero, and Windows writes at most `size` bytes.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                pcwstr(&key),
                pcwstr(&name),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        match read {
            ERROR_SUCCESS => return Some(text(&buffer)),
            ERROR_MORE_DATA if buffer.len() < 1 << 16 => buffer.resize(1 << 16, 0),
            _ => return None,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use bex_core::{backend::Backend, job::Cancel, location::Location};
    use windows::Win32::NetworkManagement::WNet::{CONNECT_UPDATE_PROFILE, WNetCancelConnection2W};

    use super::*;
    use crate::{
        Drive, DriveKind, Places,
        win::{disk::LocalBackend, places::WindowsPlaces},
    };

    /// A letter for the Windows folder by way of the network, which is forgotten in the end.
    struct Mapped(char);

    impl Mapped {
        const SHARE: &str = r"\\localhost\C$\Windows";

        fn new() -> Self {
            let free = |letter: &char| !is_there(*letter) && remembered(*letter).is_none();
            let mapped = Self(('A'..='Z').rev().find(free).unwrap());
            let (mut local, mut remote) = (mapped.name(), wide(Self::SHARE));
            let resource = NETRESOURCEW {
                dwType: RESOURCETYPE_DISK,
                lpLocalName: PWSTR(local.as_mut_ptr()),
                lpRemoteName: PWSTR(remote.as_mut_ptr()),
                ..Default::default()
            };
            let none = PCWSTR::null();
            // SAFETY: the texts end with a zero and live until the call returns.
            let added =
                unsafe { WNetAddConnection2W(&resource, none, none, CONNECT_UPDATE_PROFILE) };
            assert_eq!(added, ERROR_SUCCESS);
            mapped
        }

        fn name(&self) -> Vec<u16> {
            wide(&format!("{}:", self.0))
        }

        fn let_go(&self, flags: NET_CONNECT_FLAGS) {
            // SAFETY: the text ends with a zero.
            let _ = unsafe { WNetCancelConnection2W(pcwstr(&self.name()), flags, true) };
        }

        fn drive(&self) -> Option<Drive> {
            let drives = WindowsPlaces.drives();
            let mut drives = drives.into_iter();
            drives.find(|drive| drive.root.drive_letter() == Some(self.0))
        }
    }

    impl Drop for Mapped {
        fn drop(&mut self) {
            self.let_go(CONNECT_UPDATE_PROFILE);
        }
    }

    #[test]
    fn reading_a_remembered_drive_connects_it() {
        let mapped = Mapped::new();
        let before = mapped.drive().unwrap();
        let share = LocalPath::parse(Mapped::SHARE);
        assert_eq!((before.kind, before.connected), (DriveKind::Network, true));
        assert_eq!(before.remote, share);

        // Only the connection goes, as if there had been no network at the last sign-in.
        mapped.let_go(NET_CONNECT_FLAGS(0));
        let away = mapped.drive().unwrap();
        assert_eq!((away.kind, away.connected), (DriveKind::Network, false));
        assert_eq!((&away.remote, &away.root), (&share, &before.root));
        // Asking about its room is no reason to call the server.
        assert!(WindowsPlaces.volume_info(&away.root).is_err());
        assert!(!mapped.drive().unwrap().connected);

        let backend = LocalBackend::new(away.root.clone());
        assert!(backend.caps().remote);
        let folder = Location::Local(away.root.join("System32").unwrap());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert!(backend.stat(&folder).is_ok()));
            }
        });
        assert_eq!(mapped.drive(), Some(before));

        mapped.let_go(NET_CONNECT_FLAGS(0));
        let mut found = 0;
        let mut count = |_| found += 1;
        let cancel = Cancel::new();
        backend
            .list_each(&folder, &mut Vec::new(), &cancel, &mut count)
            .unwrap();
        assert!(found > 100);
    }

    #[test]
    fn a_letter_nobody_knows() {
        let free = |letter: &char| !is_there(*letter) && remembered(*letter).is_none();
        let letter = ('A'..='Z').find(free).unwrap();
        let root = LocalPath::parse(&format!(r"{letter}:\")).unwrap();
        assert!(connect_drive_of(&root).is_ok());
        assert!(!is_there(letter));
    }
}
