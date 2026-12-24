//! Puts items into the recycle bin the way the shell does, but without it.
//!
//! The shell's own operation can't be trusted with this. A file that is too large for the bin is announced as one that
//! will be recycled, and then deleted for good. With others in the same operation, the first of them is lost as well,
//! however small it is (tried on Windows 11, see the tests of [`file_operation`](super::file_operation)). It also takes
//! 10 ms for a file, and goes through a folder file by file.
//!
//! The bin of a volume is a folder, `$Recycle.Bin\<SID>`. A recycled item is the item itself, renamed to `$R` and six
//! signs, with a small file `$I` beside it that says where it was. A rename can't lose anything, and is one step for a
//! folder of any size. Explorer shows such items like its own, and [`restore`](crate::RecycleBin::restore) takes the
//! same way back.

use std::{
    ffi::c_void,
    fs,
    hash::{BuildHasher, Hasher, RandomState},
    io::{self, Read, Write},
    os::windows::{
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
};

use bex_core::{
    entry::Time,
    error::{Error, ErrorKind, Result},
    name::{Name, NameRef},
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Security::*,
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetVolumeInformationW},
        System::{
            SystemServices::FILE_PERSISTENT_ACLS,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::PCWSTR,
};

use super::{error, file_ops, pcwstr, text};

/// What one person has in the bin of one volume.
pub(super) struct BinFolder(LocalPath);

impl BinFolder {
    /// The folder on the volume that is mounted here, a text with a slash and a zero at the end.
    ///
    /// `None` if it isn't there yet, or isn't one that Windows made. Then the shell has to do it, which makes the folder.
    pub fn on(mount: &[u16]) -> Option<Self> {
        let mut flags = 0;
        // SAFETY: the text ends with a zero, and `flags` is a number of ours.
        unsafe {
            let flags = Some(&raw mut flags);
            GetVolumeInformationW(PCWSTR(mount.as_ptr()), None, None, flags, None, None).ok()?;
        }
        // Without permissions, as on FAT, the bin looks different.
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return None;
        }
        let user = User::current().ok()?;
        let all = LocalPath::parse(&text(mount))?.join(NameRef::new("$Recycle.Bin"))?;
        let own = all.join(NameRef::new(&user.sid_text()?))?;
        // Somebody else on this PC could have made it first, to read what lands there.
        (is_real_folder(&all) && is_real_folder(&own) && user.owns(&own)).then_some(Self(own))
    }

    /// Bytes in it now. The shell's answer to this takes 0.1 ms for each item, and people have thousands.
    pub fn holds(&self) -> Result<u64> {
        let mut all = 0;
        for item in fs::read_dir(self.0.to_path_buf())? {
            let item = item?;
            let name = Name::from_os(&item.file_name());
            if let Some(rest) = name.as_bytes().strip_prefix(b"$R") {
                let about = item.metadata()?; // from the listing
                all += match about.is_dir() {
                    true => self.recorded_size(rest).unwrap_or_default(),
                    false => about.len(),
                };
            }
        }
        Ok(all)
    }

    /// What the record of a folder says about its size.
    fn recorded_size(&self, name: &[u8]) -> Option<u64> {
        let record = self.0.join(&Name::from_wtf8(&[b"$I", name].concat())?)?;
        let mut start = [0; 16];
        let mut file = fs::File::open(record.to_path_buf()).ok()?;
        file.read_exact(&mut start).ok()?;
        start.last_chunk().map(|size| u64::from_le_bytes(*size))
    }

    /// Moves an item in and returns where it is now. `size` is what the bin will show for it.
    pub fn put(&self, item: &LocalPath, size: u64) -> Result<LocalPath> {
        self.record(item, size, |place| file_ops::rename(item, place, false))
    }

    /// Writes down an item that somebody else will move in, and returns where to.
    pub fn reserve(&self, item: &LocalPath, size: u64) -> Result<LocalPath> {
        self.record(item, size, |_| Ok(()))
    }

    fn record(
        &self,
        item: &LocalPath,
        size: u64,
        then: impl Fn(&LocalPath) -> Result<()>,
    ) -> Result<LocalPath> {
        for _ in 0..20 {
            let (record, place) = self.names(item)?;
            // The record first. One without an item is a dead entry that nobody sees. An item without a record would be
            // hidden and take up room for ever.
            let mut file = match fs::File::create_new(record.to_path_buf()) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                other => other?,
            };
            let written = file.write_all(&record_of(item, size));
            drop(file);
            let moved = written.map_err(Error::from).and_then(|()| then(&place));
            if moved.is_err()
                && let Err(e) = file_ops::delete(&record, true)
            {
                log::warn!("the bin keeps a dead entry: {e}");
            }
            // Explorer isn't told, which would take longer than all the rest. It watches its folders and the bin.
            return moved.map(|()| place);
        }
        Err(Error::other("no free name in the bin"))
    }

    /// Names for the record and for the item. The item keeps its extension, which decides about its icon.
    fn names(&self, item: &LocalPath) -> Result<(LocalPath, LocalPath)> {
        const SIGNS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        // The standard library makes a new random number for each of these.
        let mut number = RandomState::new().build_hasher().finish();
        let six: [u8; 6] = std::array::from_fn(|_| {
            let sign = SIGNS[(number % 36) as usize];
            number /= 36;
            sign
        });
        let name = item.file_name().map_or(&[][..], NameRef::as_bytes);
        let dot = name.iter().rposition(|&b| b == b'.');
        // A name ends at 255. One like that has no real extension.
        let dot = dot.filter(|&dot| name.len() - dot < 200);
        let extension = &name[dot.unwrap_or(name.len())..];
        let place = |start: &[u8]| {
            let name = Name::from_wtf8(&[start, &six, extension].concat())?;
            self.0.join(&name)
        };
        place(b"$I")
            .zip(place(b"$R"))
            .ok_or_else(|| ErrorKind::TooLong.into())
    }
}

/// The version of Windows 10 and later: 2, size, time, length of the path with its zero, path.
fn record_of(item: &LocalPath, size: u64) -> Vec<u8> {
    let path = item.to_shell();
    let mut record = Vec::with_capacity(28 + 2 * path.len());
    record.extend(2u64.to_le_bytes());
    record.extend(size.to_le_bytes());
    record.extend(Time::now().filetime().to_le_bytes());
    record.extend((path.len() as u32).to_le_bytes());
    record.extend(path.iter().flat_map(|unit| unit.to_le_bytes()));
    record
}

fn is_real_folder(path: &LocalPath) -> bool {
    fs::symlink_metadata(path.to_path_buf()).is_ok_and(|about| {
        about.is_dir() && about.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
    })
}

/// Room for a structure of Windows that contains a SID. In numbers of eight bytes, because it has to be aligned.
type Sized8 = Vec<u64>;

/// The person this process runs for: a `TOKEN_USER`.
struct User(Sized8);

impl User {
    fn current() -> Result<Self> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo handle needs no closing, and `token` is ours.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.map_err(error)?;
        // SAFETY: just opened, and nobody else has it.
        let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
        // More than a TOKEN_USER with the longest SID (68 bytes) needs.
        let (mut user, mut size) = (vec![0u64; 16], 0);
        let room = (user.len() * 8) as u32;
        // SAFETY: Windows is told how much room there is.
        unsafe {
            let to = Some(user.as_mut_ptr().cast::<c_void>());
            let token = HANDLE(token.as_raw_handle());
            GetTokenInformation(token, TokenUser, to, room, &mut size).map_err(error)?;
        }
        Ok(Self(user))
    }

    fn sid(&self) -> PSID {
        // SAFETY: Windows has filled this with a TOKEN_USER, and the numbers are aligned for it. Its SID lies behind it
        // in the same memory, which lives as long as `self`.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// `S-1-5-21-…`. Always with a decimal authority, as the shell names the folder.
    fn sid_text(&self) -> Option<String> {
        let sid = self.sid();
        // SAFETY: a valid SID, and the parts are read within the count it gives.
        unsafe {
            let authority = (*GetSidIdentifierAuthority(sid)).Value;
            let authority = authority
                .iter()
                .fold(0u64, |all, &b| all << 8 | u64::from(b));
            let count = u32::from(*GetSidSubAuthorityCount(sid));
            let parts = (0..count).map(|i| format!("-{}", *GetSidSubAuthority(sid, i)));
            (count > 0).then(|| format!("S-1-{authority}{}", parts.collect::<String>()))
        }
    }

    /// Whether the person or Windows itself is the owner of a folder.
    fn owns(&self, folder: &LocalPath) -> bool {
        let path = folder.to_win32();
        let (mut about, mut size) = (vec![0u64; 64], 0);
        let room = (about.len() * 8) as u32;
        let descriptor = PSECURITY_DESCRIPTOR(about.as_mut_ptr().cast());
        let (mut owner, mut is_default) = (PSID::default(), false.into());
        // SAFETY: Windows is told how much room there is. The owner is a pointer into `about`, which is still there.
        unsafe {
            let asked = OWNER_SECURITY_INFORMATION.0;
            GetFileSecurityW(pcwstr(&path), asked, Some(descriptor), room, &mut size).as_bool()
                && GetSecurityDescriptorOwner(descriptor, &mut owner, &mut is_default).is_ok()
                && !owner.is_invalid()
                && (EqualSid(owner, self.sid()).is_ok()
                    || IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
                    || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool())
        }
    }
}
