//! Known folders and drives (windows-shell.md, section 11).

use bex_core::{error::Result, path::LocalPath};
use windows::{
    Win32::{
        Foundation::MAX_PATH,
        NetworkManagement::WNet::WNetGetConnectionW,
        Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW, QueryDosDeviceW,
        },
        System::{
            Com::CoTaskMemFree,
            SystemServices::FILE_READ_ONLY_VOLUME,
            WindowsProgramming::{
                DRIVE_CDROM, DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOTE,
                DRIVE_REMOVABLE,
            },
        },
        UI::Shell::*,
    },
    core::PWSTR,
};

use super::{
    error,
    events::{self, Topic},
    network, pcwstr, shell, text,
};
use crate::{
    Changed, Drive, DriveKind, KnownFolder, OutsidePins, PinSource, PinsVersion, Places,
    Registration, Reply, VolumeInfo,
};

/// Known folders and drives from Windows.
pub struct WindowsPlaces;

impl Places for WindowsPlaces {
    fn known_folder(&self, which: KnownFolder) -> Option<LocalPath> {
        let id = match which {
            KnownFolder::Profile => FOLDERID_Profile,
            KnownFolder::Desktop => FOLDERID_Desktop,
            KnownFolder::Documents => FOLDERID_Documents,
            KnownFolder::Downloads => FOLDERID_Downloads,
            KnownFolder::Pictures => FOLDERID_Pictures,
            KnownFolder::Music => FOLDERID_Music,
            KnownFolder::Videos => FOLDERID_Videos,
            KnownFolder::OneDrive => FOLDERID_OneDrive,
            KnownFolder::RoamingAppData => FOLDERID_RoamingAppData,
            KnownFolder::LocalAppData => FOLDERID_LocalAppData,
        };
        // SAFETY: Windows allocates the text, which is read once and then freed.
        unsafe {
            // DONT_VERIFY: the folder may be on a server that is off, and must not be looked at.
            let path = SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None).ok()?;
            let found = LocalPath::from_utf16(path.as_wide());
            CoTaskMemFree(Some(path.0.cast()));
            found
        }
    }

    fn drives(&self) -> Vec<Drive> {
        ('A'..='Z')
            .filter_map(|letter| {
                let connected = network::is_there(letter);
                if !connected {
                    network::remembered(letter)?;
                }
                let root = LocalPath::parse(&format!(r"{letter}:\"))?;
                Some(drive(root, connected))
            })
            .collect()
    }

    fn volume_info(&self, at: &LocalPath) -> Result<VolumeInfo> {
        let root = root_text(&at.root());
        let (mut label, mut file_system, mut flags) =
            ([0; MAX_PATH as usize + 1], [0; MAX_PATH as usize + 1], 0);
        let mut info = VolumeInfo::default();
        // SAFETY: `root` ends with a zero, and everything else is a buffer or a number of ours.
        unsafe {
            GetVolumeInformationW(
                pcwstr(&root),
                Some(&mut label),
                None,
                None,
                Some(&mut flags),
                Some(&mut file_system),
            )
            .map_err(error)?;
            GetDiskFreeSpaceExW(
                pcwstr(&root),
                Some(&mut info.free),
                Some(&mut info.total),
                None,
            )
            .map_err(error)?;
        }
        (info.label, info.file_system) = (text(&label), text(&file_system));
        info.read_only = flags & FILE_READ_ONLY_VOLUME != 0;
        Ok(info)
    }

    fn on_drives_changed(&self, changed: Changed) -> Result<Registration> {
        events::subscribe(Topic::Drives, changed)
    }

    fn on_network_changed(&self, changed: Changed) -> Result<Registration> {
        events::subscribe(Topic::Network, changed)
    }

    fn outside_pins(
        &self,
        of: PinSource,
        known: Option<PinsVersion>,
        reply: Reply<Option<OutsidePins>>,
    ) {
        shell::outside_pins(of, known, reply);
    }
}

/// What Windows remembers about a letter. Quick: asks no drive and no server.
pub fn drive(root: LocalPath, connected: bool) -> Drive {
    let remote = remote_of(&root);
    Drive {
        kind: drive_kind(&root),
        label: remote.as_ref().and_then(network::label_of),
        remote,
        root,
        connected,
    }
}

/// `C:\` or `\\server\share\`: these calls want the slash at the end.
fn root_text(root: &LocalPath) -> Vec<u16> {
    let mut text = root.to_shell();
    text.pop();
    if text.last() != Some(&(b'\\' as u16)) {
        text.push(b'\\' as u16);
    }
    text.push(0);
    text
}

/// What a drive or share is. Quick: asks no drive and no server.
pub fn drive_kind(root: &LocalPath) -> DriveKind {
    if root.is_unc() {
        return DriveKind::Network;
    }
    // SAFETY: the text ends with a zero.
    match unsafe { GetDriveTypeW(pcwstr(&root_text(root))) } {
        DRIVE_FIXED => DriveKind::Fixed,
        DRIVE_REMOVABLE => DriveKind::Removable,
        DRIVE_REMOTE => DriveKind::Network,
        DRIVE_CDROM => DriveKind::Optical,
        DRIVE_RAMDISK => DriveKind::Ram,
        DRIVE_NO_ROOT_DIR if remote_of(root).is_some() => DriveKind::Network,
        _ => DriveKind::Unknown,
    }
}

/// Whether a letter stands for a folder, as `subst` makes them. Windows calls such a drive by the kind of the disk that
/// the folder is on. Quick: asks no drive.
pub fn is_substituted(root: &LocalPath) -> bool {
    let Some(letter) = root.drive_letter() else {
        return false;
    };
    let name = [letter as u16, b':' as u16, 0];
    // Only how it begins matters, but Windows says nothing at all when there is no room for the rest.
    let mut target = vec![0u16; 32_768];
    // SAFETY: `name` ends with a zero, and Windows is told the size of the buffer.
    let length = unsafe { QueryDosDeviceW(pcwstr(&name), Some(&mut target)) };
    // A disk is `\Device\HarddiskVolume3`, a folder `\??\C:\work`.
    let folder: Vec<u16> = r"\??\".encode_utf16().collect();
    length > 0 && target.starts_with(&folder)
}

/// The share behind a letter, or the folder in it, also if the drive isn't connected. Quick: Windows remembers it. `None`
/// for other drives.
pub fn remote_of(root: &LocalPath) -> Option<LocalPath> {
    let letter = root.drive_letter()?;
    if !network::is_there(letter) {
        return network::remembered(letter);
    }
    let name = [letter as u16, b':' as u16, 0];
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: `name` ends with a zero, and Windows is told the size of the buffer.
    let result =
        unsafe { WNetGetConnectionW(pcwstr(&name), Some(PWSTR(buffer.as_mut_ptr())), &mut length) };
    if result.is_err() {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0)?;
    LocalPath::from_utf16(&buffer[..end])
}

/// Whether the volume can't be written to: a write-protected card, for example. Blocks as long as the drive does.
pub fn is_read_only(root: &LocalPath) -> bool {
    let mut flags = 0;
    // SAFETY: the text ends with a zero.
    let asked = unsafe {
        GetVolumeInformationW(
            pcwstr(&root_text(root)),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )
    };
    asked.is_ok() && flags & FILE_READ_ONLY_VOLUME != 0
}
