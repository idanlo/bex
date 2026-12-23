//! Disks and shares (windows-shell.md, sections 1 and 3).

use std::{
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    mem::{offset_of, size_of, size_of_val},
    ops::{ControlFlow, Range},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

use bex_core::{
    backend::{Backend, Caps, Sink, VolumeKey, WriteOpts},
    entry::{Entry, FileId, Kind},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::Location,
    name::{Name, NameRef},
    path::LocalPath,
};
use windows::Win32::{
    Foundation::*,
    NetworkManagement::NetManagement::{MAX_PREFERRED_LENGTH, NetApiBufferFree},
    Storage::FileSystem::*,
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
            STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
        },
    },
};

use super::{error, pcwstr, places};
use crate::{
    DriveKind,
    listing::{self, Class},
};

/// Disks and shares through Windows' own calls, with paths of any length and names of any shape.
///
/// One value serves one drive or share, because [`caps`](Backend::caps) depends on it. Make them with
/// [`register_disks`](crate::register_disks).
///
/// Deleting, renaming, writing and copying answer `Unsupported` so far.
pub struct LocalBackend {
    root: LocalPath,
    /// This file system refused to give file ids once, and is not asked again.
    no_ids: AtomicBool,
}

/// The most that comes back in one call from NTFS and over SMB (windows-shell.md, section 1).
const BUFFER: usize = 64 * 1024;

const SHARE_ALL: FILE_SHARE_MODE =
    FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);

// `listing` reads these structures by offset.
const _: () = {
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, NextEntryOffset) == listing::NEXT);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, CreationTime) == listing::CREATED);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, LastWriteTime) == listing::MODIFIED);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, EndOfFile) == listing::SIZE);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileAttributes) == listing::ATTRIBUTES);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength) == listing::NAME_LENGTH);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, ReparsePointTag) == listing::EXTENDED_TAG);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileId) == listing::EXTENDED_ID);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileName) == listing::EXTENDED_NAME);
    assert!(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset) == listing::NEXT);
    assert!(offset_of!(FILE_FULL_DIR_INFO, CreationTime) == listing::CREATED);
    assert!(offset_of!(FILE_FULL_DIR_INFO, LastWriteTime) == listing::MODIFIED);
    assert!(offset_of!(FILE_FULL_DIR_INFO, EndOfFile) == listing::SIZE);
    assert!(offset_of!(FILE_FULL_DIR_INFO, FileAttributes) == listing::ATTRIBUTES);
    assert!(offset_of!(FILE_FULL_DIR_INFO, FileNameLength) == listing::NAME_LENGTH);
    assert!(offset_of!(FILE_FULL_DIR_INFO, EaSize) == listing::EA_SIZE);
    assert!(offset_of!(FILE_FULL_DIR_INFO, FileName) == listing::FULL_NAME);
};

impl LocalBackend {
    /// The backend for the drive or share with this root. Quick: asks nothing.
    pub fn new(root: LocalPath) -> Self {
        Self {
            root,
            no_ids: AtomicBool::new(false),
        }
    }

    /// Whether listings here carry file ids, as far as is known.
    pub fn has_ids(&self) -> bool {
        !self.no_ids.load(Relaxed)
    }
}

fn path(at: &Location) -> Result<&LocalPath> {
    at.local().ok_or_else(Error::unsupported)
}

/// Opens a file or folder. `flags` decides whether a link is followed.
fn open(path: &LocalPath, access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Result<OwnedHandle> {
    let path = path.to_win32();
    // Without BACKUP_SEMANTICS folders can't be opened.
    let flags = flags | FILE_FLAG_BACKUP_SEMANTICS;
    // SAFETY: `path` ends with a zero and lives until the call returns.
    let handle = unsafe {
        CreateFileW(
            pcwstr(&path),
            access,
            SHARE_ALL,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    };
    // SAFETY: the handle was just opened and nobody else has it.
    handle
        .map(|h| unsafe { OwnedHandle::from_raw_handle(h.0) })
        .map_err(error)
}

/// Asks about an open file. `T` has to be the structure that belongs to the class.
///
/// # Safety
/// `T` must be the structure that `GetFileInformationByHandleEx` documents for `class`, of fixed size, and valid for
/// every bit pattern.
unsafe fn ask<T: Default>(file: &OwnedHandle, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T> {
    let mut info = T::default();
    // SAFETY: the buffer is as large as we say, and by the caller's promise any content is a valid `T`.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            class,
            (&raw mut info).cast(),
            size_of::<T>() as u32,
        )
    }
    .map_err(error)?;
    Ok(info)
}

fn attributes(file: &OwnedHandle) -> Result<FILE_ATTRIBUTE_TAG_INFO> {
    // SAFETY: the structure of this class, made of integers.
    unsafe { ask(file, FileAttributeTagInfo) }
}

fn id(file: &OwnedHandle) -> Result<FILE_ID_INFO> {
    // SAFETY: the structure of this class, made of integers.
    unsafe { ask(file, FileIdInfo) }
}

impl Backend for LocalBackend {
    fn caps(&self) -> Caps {
        let base = Caps {
            real_paths: true,
            ..Caps::default()
        };
        if self.root.is_server() {
            return Caps {
                remote: true,
                ..base
            };
        }
        let kind = places::drive_kind(&self.root);
        let remote = kind == DriveKind::Network;
        Caps {
            // Only disks that Windows calls fixed have a bin. USB sticks and shares delete for good.
            recycle_bin: kind == DriveKind::Fixed,
            watch: kind != DriveKind::Optical,
            rename: true,
            set_times: true,
            // Not asked for a share: that goes to the server, and says nothing about permissions anyway.
            write: kind != DriveKind::Optical && (remote || !places::is_read_only(&self.root)),
            seek_penalty: !remote && seek_penalty(&self.root),
            remote,
            ..base
        }
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        let Some(path) = at.local() else {
            return VolumeKey::new("none");
        };
        let root = path.root();
        if places::drive_kind(&root) == DriveKind::Network {
            // By share and not by serial number: servers give the same number to several shares, and moving from one to
            // the other fails. The letter of a mapped drive is the same place as its share.
            let share = places::remote_of(&root).unwrap_or(root);
            return VolumeKey::new(Location::Local(share).folder_key());
        }
        // A link is on the volume it lies on. For something that isn't there yet, it is the folder it goes into, and
        // links to that are followed: things are created on the other side.
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        let mut at = Some(path.clone());
        while let Some(path) = at {
            if let Ok(id) = open(&path, FILE_READ_ATTRIBUTES.0, flags).and_then(|file| id(&file)) {
                return VolumeKey::new(format!("disk:{:016x}", id.VolumeSerialNumber));
            }
            flags = FILE_FLAGS_AND_ATTRIBUTES(0);
            at = path.parent();
        }
        VolumeKey::new(Location::Local(root).folder_key())
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        let folder = path(at)?;
        cancel.check()?;
        if let (true, Some(server)) = (folder.is_server(), folder.server()) {
            let shares = shares(server).map_err(|e| e.at(at))?;
            let _ = sink(shares);
            return Ok(());
        }
        // Follows a junction or link, since that is what the person opened.
        let handle = open(
            folder,
            FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
            FILE_FLAGS_AND_ATTRIBUTES(0),
        )
        .map_err(|e| e.at(at))?;
        let mut buffer = vec![0u64; BUFFER / size_of::<u64>()]; // `u64` for the alignment Windows wants
        let mut class = if self.has_ids() {
            Class::Extended
        } else {
            Class::Full
        };
        let mut first = true;
        loop {
            cancel.check()?;
            let info = if class == Class::Extended {
                FileIdExtdDirectoryInfo
            } else {
                FileFullDirectoryInfo
            };
            // SAFETY: the buffer is as large as we say, and Windows writes nothing but plain bytes into it.
            let result = unsafe {
                GetFileInformationByHandleEx(
                    HANDLE(handle.as_raw_handle()),
                    info,
                    buffer.as_mut_ptr().cast(),
                    BUFFER as u32,
                )
            };
            if let Err(e) = result {
                let code = WIN32_ERROR::from_error(&e).unwrap_or_default();
                match code {
                    ERROR_NO_MORE_FILES => return Ok(()),
                    // The root of an empty drive has no `.` to report.
                    ERROR_FILE_NOT_FOUND if first => return Ok(()),
                    ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION
                        if first =>
                    {
                        // Either it is a file, which can be opened like a folder but not listed, or this file system
                        // doesn't know the class.
                        if attributes(&handle)
                            .is_ok_and(|a| a.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0)
                        {
                            return Err(Error::from_windows(ERROR_DIRECTORY.0).at(at));
                        }
                        if class == Class::Extended {
                            log::debug!("{} lists without file ids: {}", self.root, error(e));
                            self.no_ids.store(true, Relaxed);
                            class = Class::Full;
                            continue;
                        }
                    }
                    _ => {}
                }
                return Err(error(e).at(at));
            }
            first = false;
            // SAFETY: any `u64` is eight valid bytes, and the slice covers exactly the vector.
            let bytes = unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size_of_val(&buffer[..]))
            };
            let entries = listing::read(bytes, class);
            if !entries.is_empty() && sink(entries).is_break() {
                return Ok(());
            }
        }
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        let path = path(at)?;
        if path.is_server() {
            return Ok(Entry {
                kind: Kind::Folder,
                ..Entry::new(path.name_or_root(), Kind::Folder)
            });
        }
        // The folder knows the item's name in its true spelling, and answers for files that are locked. The file itself
        // knows its size better: while it is written to, the folder's number is old.
        let found = path.file_name().map(|name| find(path, name));
        let opened = open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)
            .and_then(|file| about(&file));
        let mut entry = match (opened, found) {
            (Ok(opened), found) => {
                let name = found
                    .and_then(Result::ok)
                    .map_or_else(|| path.name_or_root(), |found| found.name);
                Entry { name, ..opened }
            }
            (Err(e), Some(Ok(found))) if e.kind() != ErrorKind::NotFound => found,
            (Err(e), _) => return Err(e.at(at)),
        };
        if path.is_root() {
            entry.kind = if path.is_unc() {
                Kind::Share
            } else {
                Kind::Drive
            };
        }
        Ok(entry)
    }

    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        let failed = |e: std::io::Error| Error::from(e).at(at);
        let mut file: File = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_ALL.0)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(path(at)?.to_path_buf())
            .map_err(failed)?;
        let Some(range) = range else {
            return Ok(Box::new(file));
        };
        file.seek(SeekFrom::Start(range.start)).map_err(failed)?;
        Ok(Box::new(file.take(range.end.saturating_sub(range.start))))
    }

    fn open_write(&self, _: &Location, _: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        Err(Error::unsupported())
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        fs::create_dir(path(at)?.to_path_buf()).map_err(|e| Error::from(e).at(at))
    }

    fn delete(&self, _: &Location) -> Result<()> {
        Err(Error::unsupported())
    }

    fn delete_many(&self, _: &[Location], _: &Cancel) -> Result<Vec<(Location, Error)>> {
        Err(Error::unsupported())
    }
}

/// Everything but the name, from the file itself.
fn about(file: &OwnedHandle) -> Result<Entry> {
    // SAFETY: the structures of these classes, made of integers and flags of one byte that Windows sets to 0 or 1.
    let (basic, standard): (FILE_BASIC_INFO, FILE_STANDARD_INFO) =
        unsafe { (ask(file, FileBasicInfo)?, ask(file, FileStandardInfo)?) };
    // Some shares don't answer these two. Without them it is a file without a link and without an id.
    let tag = attributes(file).map_or(0, |a| a.ReparseTag);
    let id = id(file)
        .ok()
        .map(|i| FileId::new(u128::from_le_bytes(i.FileId.Identifier)));
    let (modified, created) = (basic.LastWriteTime, basic.CreationTime);
    Ok(listing::entry(
        basic.FileAttributes,
        tag,
        standard.EndOfFile,
        modified,
        created,
        id,
    ))
}

/// The item as its folder describes it, without an id.
fn find(path: &LocalPath, name: NameRef<'_>) -> Result<Entry> {
    // These are wildcards here, and would find another file. No file on a Windows disk has them in its name.
    if name.as_bytes().iter().any(|b| b"*?<>\"".contains(b)) {
        return Err(ErrorKind::NotFound.into());
    }
    let path = path.to_win32();
    let mut data = WIN32_FIND_DATAW::default();
    let to: *mut c_void = (&raw mut data).cast();
    // SAFETY: `path` ends with a zero, and `data` is the structure that both info levels fill.
    unsafe {
        let search = FindFirstFileExW(
            pcwstr(&path),
            FindExInfoBasic,
            to,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_FLAGS(0),
        )
        .map_err(error)?;
        let _ = FindClose(search);
    }
    let join = |high: u32, low: u32| ((high as u64) << 32 | low as u64) as i64;
    let time = |t: FILETIME| join(t.dwHighDateTime, t.dwLowDateTime);
    let size = join(data.nFileSizeHigh, data.nFileSizeLow);
    let length = data
        .cFileName
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(data.cFileName.len());
    Ok(Entry {
        name: Name::from_utf16(&data.cFileName[..length]),
        // The tag is in `dwReserved0` for items that have one.
        ..listing::entry(
            data.dwFileAttributes,
            data.dwReserved0,
            size,
            time(data.ftLastWriteTime),
            time(data.ftCreationTime),
            None,
        )
    })
}

/// Whether the disk under a drive letter has to move a head. "No" if it can't be told.
fn seek_penalty(root: &LocalPath) -> bool {
    let Some(letter) = root.drive_letter() else {
        return false;
    };
    let device: Vec<u16> = format!(r"\\.\{letter}:")
        .encode_utf16()
        .chain([0])
        .collect();
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut length = 0;
    // SAFETY: `device` ends with a zero. No access is asked for, which is enough for this question and needs no rights.
    let handle = unsafe {
        CreateFileW(
            pcwstr(&device),
            0,
            SHARE_ALL,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    };
    let Ok(handle) = handle else { return false };
    // SAFETY: the handle was just opened and nobody else has it.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    // SAFETY: both structures belong to this question, and their sizes are passed along.
    let asked = unsafe {
        DeviceIoControl(
            HANDLE(handle.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&raw mut answer).cast()),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut length),
            None,
        )
    };
    asked.is_ok()
        && length as usize == size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()
        && answer.IncursSeekPenalty
}

/// The shares of a server that people are meant to see: not `C$` and not printers.
fn shares(server: NameRef<'_>) -> Result<Vec<Entry>> {
    let mut server = server.to_utf16();
    server.push(0);
    let (mut buffer, mut read, mut total) = (null_mut(), 0, 0);
    // SAFETY: `server` ends with a zero. Windows allocates the buffer, which is freed below.
    let code = unsafe {
        NetShareEnum(
            pcwstr(&server),
            1,
            &mut buffer,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            None,
        )
    };
    if code != ERROR_SUCCESS.0 && code != ERROR_MORE_DATA.0 {
        return Err(Error::from_windows(code));
    }
    if buffer.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: at level 1 the buffer holds `read` of these structures.
    let list = unsafe { std::slice::from_raw_parts(buffer.cast::<SHARE_INFO_1>(), read as usize) };
    let shares = list
        .iter()
        .filter(|s| {
            s.shi1_type.0 & 0xFF == STYPE_DISKTREE.0 && s.shi1_type.0 & STYPE_SPECIAL.0 == 0
        })
        // SAFETY: the name points to text ending with a zero, in the same buffer.
        .map(|s| {
            Entry::new(
                Name::from_utf16(unsafe { s.shi1_netname.as_wide() }),
                Kind::Share,
            )
        })
        .collect();
    // SAFETY: comes from `NetShareEnum`, and nothing refers to it any more.
    unsafe { NetApiBufferFree(Some(buffer.cast())) };
    Ok(shares)
}
