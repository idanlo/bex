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
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

use bex_core::{
    backend::{Backend, Caps, Meta, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, FileId, Kind, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::Cancel,
    location::Location,
    name::{Name, NameRef},
    path::LocalPath,
};
use smallvec::SmallVec;
use windows::{
    Wdk::Storage::FileSystem::{
        FILE_INFORMATION_CLASS, FILE_STAT_INFORMATION, FileStatInformation,
    },
    Win32::{
        Foundation::*,
        NetworkManagement::NetManagement::{MAX_PREFERRED_LENGTH, NetApiBufferFree},
        Storage::FileSystem::*,
        System::{
            IO::{DeviceIoControl, IO_STATUS_BLOCK},
            Ioctl::{
                DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY,
                PropertyStandardQuery, STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::{error, file_ops, network, pcwstr, places};
use crate::{
    DriveKind,
    listing::{self, Class, Facts},
};

/// Disks and shares through Windows' own calls, with paths of any length and names of any shape.
///
/// One value serves one drive or share, because [`caps`](Backend::caps) depends on it. Make them with
/// [`register_disks`](crate::register_disks).
pub struct LocalBackend {
    root: LocalPath,
    /// This share refused to give file ids once, and is not asked again.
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
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, AllocationSize) == listing::ALLOCATED);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileAttributes) == listing::ATTRIBUTES);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength) == listing::NAME_LENGTH);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, ReparsePointTag) == listing::EXTENDED_TAG);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileId) == listing::EXTENDED_ID);
    assert!(offset_of!(FILE_ID_EXTD_DIR_INFO, FileName) == listing::EXTENDED_NAME);
    assert!(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset) == listing::NEXT);
    assert!(offset_of!(FILE_FULL_DIR_INFO, CreationTime) == listing::CREATED);
    assert!(offset_of!(FILE_FULL_DIR_INFO, LastWriteTime) == listing::MODIFIED);
    assert!(offset_of!(FILE_FULL_DIR_INFO, EndOfFile) == listing::SIZE);
    assert!(offset_of!(FILE_FULL_DIR_INFO, AllocationSize) == listing::ALLOCATED);
    assert!(offset_of!(FILE_FULL_DIR_INFO, FileAttributes) == listing::ATTRIBUTES);
    assert!(offset_of!(FILE_FULL_DIR_INFO, FileNameLength) == listing::NAME_LENGTH);
    assert!(offset_of!(FILE_FULL_DIR_INFO, EaSize) == listing::EA_SIZE);
    assert!(offset_of!(FILE_FULL_DIR_INFO, FileName) == listing::FULL_NAME);
};

/// Takes a folder and its entries, as Windows writes them into the buffer.
type RawSink<'a> = dyn FnMut(&OwnedHandle, &[u8], Class) -> ControlFlow<()> + 'a;

impl LocalBackend {
    /// The backend for the drive or share with this root. Quick: asks nothing.
    pub fn new(root: LocalPath) -> Self {
        Self {
            root,
            no_ids: AtomicBool::new(false),
        }
    }

    /// Whether listings here carry file ids, as far as is known.
    fn has_ids(&self) -> bool {
        !self.no_ids.load(Relaxed)
    }

    /// Lists a folder like [`Backend::list`], one item at a time and not in batches.
    ///
    /// `buffer` is for reuse between folders, so that going through 50,000 of them doesn't allocate one for each.
    pub fn list_each(
        &self,
        at: &Location,
        buffer: &mut Vec<u64>,
        cancel: &Cancel,
        found: &mut dyn FnMut(Entry),
    ) -> Result<()> {
        self.read_folder(at, buffer, cancel, &mut |_, bytes, class| {
            listing::each(bytes, class, found);
            ControlFlow::Continue(())
        })
    }

    /// Like [`list_each`](Self::list_each), for adding up what takes up space: with an [`allocated`](Entry::allocated)
    /// that is right for every file, or `None`.
    ///
    /// A listing alone gets some wrong, and by a lot. NTFS keeps a copy of the numbers in the folder and doesn't always
    /// bring it up to date, so a sparse file that got its length first and its content later, like many downloads,
    /// shows as taking nothing. Nor does the folder know about files that Windows compressed. Such files are asked
    /// about one by one, a few microseconds each; all others cost nothing. On a server they are not, because every
    /// question is a trip.
    ///
    /// Data that Windows still has to write out takes nothing yet. After 200 MB went into a sparse file on a busy disk,
    /// this said 0, 99 MB ten seconds later, and all of it after 50 seconds: that much was allocated, whichever way one
    /// asks. Once a program has flushed the file, the number is right at once.
    pub fn list_usage(
        &self,
        at: &Location,
        buffer: &mut Vec<u64>,
        cancel: &Cancel,
        found: &mut dyn FnMut(Entry),
    ) -> Result<()> {
        let remote = self.is_remote();
        self.read_folder(at, buffer, cancel, &mut |handle, bytes, class| {
            listing::each(bytes, class, &mut |mut entry| {
                if !cancel.is_cancelled() {
                    correct_allocated(at, Some(handle), &mut entry, remote);
                }
                found(entry);
            });
            ControlFlow::Continue(())
        })
    }

    /// One item like [`Backend::stat`], with an [`allocated`](Entry::allocated) as in
    /// [`list_usage`](Self::list_usage).
    pub fn stat_usage(&self, at: &Location) -> Result<Entry> {
        let mut entry = self.stat(at)?;
        if let Some(folder) = at.parent() {
            correct_allocated(&folder, None, &mut entry, self.is_remote());
        }
        Ok(entry)
    }

    fn is_remote(&self) -> bool {
        self.root.is_server() || places::drive_kind(&self.root) == DriveKind::Network
    }

    fn read_folder(
        &self,
        at: &Location,
        buffer: &mut Vec<u64>, // `u64` for the alignment Windows wants
        cancel: &Cancel,
        sink: &mut RawSink<'_>,
    ) -> Result<()> {
        let folder = path(at)?;
        cancel.check()?;
        network::connect_drive_of(folder).map_err(|e| e.at(at))?;
        // Follows a junction or link, since that is what the person opened.
        let handle = open(
            folder,
            FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
            FILE_FLAGS_AND_ATTRIBUTES(0),
        )
        .map_err(|e| e.at(at))?;
        if buffer.is_empty() {
            *buffer = vec![0; BUFFER / size_of::<u64>()]; // from the system, which has zeroed it already
        }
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
                        if attributes(&handle).is_ok_and(|(attributes, _)| {
                            attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
                        }) {
                            return Err(Error::from_windows(ERROR_DIRECTORY.0).at(at));
                        }
                        if class == Class::Extended {
                            log::debug!("{folder} lists without file ids: {}", error(e));
                            // Asking costs a trip to the server. Below a drive it costs next to nothing, and there
                            // can be other file systems mounted in its folders.
                            if places::drive_kind(&self.root) == DriveKind::Network {
                                self.no_ids.store(true, Relaxed);
                            }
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
            if sink(&handle, bytes, class).is_break() {
                return Ok(());
            }
        }
    }
}

/// Finds out how much of the disk a file takes, if what the listing said about it can't be trusted.
///
/// `handle` is that of the folder, if it is open.
fn correct_allocated(
    folder: &Location,
    handle: Option<&OwnedHandle>,
    entry: &mut Entry,
    remote: bool,
) {
    let unexplained = listing::is_unexplained(entry);
    if remote {
        if unexplained {
            entry.allocated = None; // many servers just don't know
        }
        return;
    }
    if !unexplained && !listing::may_be_old(entry) {
        return;
    }
    let quick = handle.and_then(|handle| allocated_in(handle, entry));
    let right = quick.or_else(|| {
        let at = folder.child(&entry.name, entry.kind)?;
        allocated_at(at.local()?)
    });
    if right.is_some() {
        entry.allocated = right;
    }
}

/// How many bytes a file takes, by its path. Opens the file, but only for its attributes: that neither reads nor locks
/// it, and needs no rights but those to its folder.
fn allocated_at(path: &LocalPath) -> Option<u64> {
    let path = path.to_win32();
    let mut high = 0;
    // SAFETY: `path` ends with a zero, and both live until the call returns.
    let low = unsafe { GetCompressedFileSizeW(pcwstr(&path), Some(&mut high)) };
    (low != INVALID_FILE_SIZE || high != 0).then(|| u64::from(high) << 32 | u64::from(low))
}

/// The same for a file in an open folder, without opening the file: 4 microseconds and not 20. `None` if that doesn't
/// work here, which depends on the file system and on what else has a hand in it.
fn allocated_in(folder: &OwnedHandle, entry: &Entry) -> Option<u64> {
    if entry.attrs.contains(Attrs::REPARSE_POINT) {
        return None; // whose number this would be is up to the driver that made it
    }
    let mut units: SmallVec<[u16; 128]> = SmallVec::new();
    entry.name.as_ref().push_utf16(&mut units);
    let bytes = u16::try_from(size_of_val(&units[..])).ok()?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: PWSTR(units.as_mut_ptr()),
    };
    let file = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        folder: HANDLE(folder.as_raw_handle()),
        name: &name,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: null(),
        security_quality: null(),
    };
    let (mut status, mut stat) = (IO_STATUS_BLOCK::default(), FILE_STAT_INFORMATION::default());
    // SAFETY: `file` is what an `OBJECT_ATTRIBUTES` is, and everything it points to lives until the call returns. The
    // two others are written to, and the last is as large as we say.
    let result = unsafe {
        NtQueryInformationByName(
            &file,
            &mut status,
            (&raw mut stat).cast(),
            size_of_val(&stat) as u32,
            FileStatInformation,
        )
    };
    result.is_ok().then_some(stat.AllocationSize.max(0) as u64)
}

/// `OBJECT_ATTRIBUTES`. The `windows` crate has it and the function in a feature that would be the only reason for all of
/// Bex to be built with yet another copy of that crate (see the workspace's `Cargo.toml`).
#[repr(C)]
struct ObjectAttributes {
    length: u32,
    folder: HANDLE,
    name: *const UNICODE_STRING,
    attributes: OBJECT_ATTRIBUTE_FLAGS,
    security_descriptor: *const c_void,
    security_quality: *const c_void,
}

windows::core::link!("ntdll.dll" "system" fn NtQueryInformationByName(
    file: *const ObjectAttributes,
    status: *mut IO_STATUS_BLOCK,
    information: *mut c_void,
    length: u32,
    class: FILE_INFORMATION_CLASS,
) -> NTSTATUS);

fn path(at: &Location) -> Result<&LocalPath> {
    at.local().ok_or_else(Error::unsupported)
}

/// Opens a file or folder. `flags` decides whether a link is followed.
pub fn open(
    path: &LocalPath,
    access: u32,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> Result<OwnedHandle> {
    open_sharing(path, access, flags, SHARE_ALL)
}

/// The same, and says what others may do with it meanwhile. With nothing, it fails with `InUse` if anybody has it open.
pub fn open_sharing(
    path: &LocalPath,
    access: u32,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
    share: FILE_SHARE_MODE,
) -> Result<OwnedHandle> {
    // The one of the `windows` crate asks COM about the error before it returns, and then the status can be another one.
    windows_core::link!("kernel32.dll" "system" fn CreateFileW(
        path: PCWSTR,
        access: u32,
        share: FILE_SHARE_MODE,
        security: *const c_void,
        how: FILE_CREATION_DISPOSITION,
        flags: FILE_FLAGS_AND_ATTRIBUTES,
        template: HANDLE,
    ) -> HANDLE);

    let path = path.to_win32();
    // Without BACKUP_SEMANTICS folders can't be opened.
    let flags = flags | FILE_FLAG_BACKUP_SEMANTICS;
    // SAFETY: `path` ends with a zero and lives until the call returns.
    let handle = unsafe {
        CreateFileW(
            pcwstr(&path),
            access,
            share,
            null(),
            OPEN_EXISTING,
            flags,
            HANDLE::default(),
        )
    };
    if !handle.is_invalid() {
        // SAFETY: the handle was just opened and nobody else has it.
        return Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) });
    }
    // At once: any other call of this thread, also one inside of `Error`, may put its own answer there.
    // SAFETY: takes nothing.
    let status = unsafe { RtlGetLastNtStatus() };
    Err(match error(windows::core::Error::from_thread()) {
        // Win32 has the code of a missing permission for it.
        e if e.kind() == ErrorKind::AccessDenied && status == STATUS_DELETE_PENDING => {
            e.with_reason(Reason::BeingDeleted)
        }
        e => e,
    })
}

// Documented, but missing in the metadata the `windows` crate is made from. As old as Windows NT.
windows_core::link!("ntdll.dll" "system" fn RtlGetLastNtStatus() -> NTSTATUS);

/// What Windows filled in, as plain bytes at the alignment of its structures. Taken as the structure itself, a byte that
/// is no `BOOLEAN` would be undefined behaviour, and drivers and servers have a say in these.
#[repr(C, align(8))]
struct Answer<const N: usize>([u8; N]);

impl<const N: usize> Answer<N> {
    fn u32(&self, at: usize) -> u32 {
        listing::u32_at(&self.0, at).unwrap_or(0)
    }

    fn i64(&self, at: usize) -> i64 {
        listing::i64_at(&self.0, at).unwrap_or(0)
    }
}

/// Asks about an open file. `N` is the size of the structure for the class.
fn ask<const N: usize>(file: &OwnedHandle, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<Answer<N>> {
    let mut answer = Answer([0; N]);
    // SAFETY: the buffer is as large as we say and aligned for every one of these structures, and any byte is valid
    // in it.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            class,
            (&raw mut answer).cast(),
            N as u32,
        )
    }
    .map_err(error)?;
    Ok(answer)
}

/// Attributes and reparse tag.
pub fn attributes(file: &OwnedHandle) -> Result<(u32, u32)> {
    type Info = FILE_ATTRIBUTE_TAG_INFO;
    match ask::<{ size_of::<Info>() }>(file, FileAttributeTagInfo) {
        Ok(answer) => Ok((
            answer.u32(offset_of!(Info, FileAttributes)),
            answer.u32(offset_of!(Info, ReparseTag)),
        )),
        // FAT has no links, and calls a question about them invalid.
        Err(e) if e.code() == Some(ERROR_INVALID_PARAMETER.0) => {
            type Basic = FILE_BASIC_INFO;
            let basic = ask::<{ size_of::<Basic>() }>(file, FileBasicInfo)?;
            Ok((basic.u32(offset_of!(Basic, FileAttributes)), 0))
        }
        Err(e) => Err(e),
    }
}

/// When anything about it changed last. Unknown on FAT.
pub fn changed(file: &OwnedHandle) -> Result<Time> {
    type Basic = FILE_BASIC_INFO;
    let basic = ask::<{ size_of::<Basic>() }>(file, FileBasicInfo)?;
    Ok(Time::from_filetime(
        basic.i64(offset_of!(Basic, ChangeTime)),
    ))
}

/// Serial number of the volume, and the id of the file on it.
pub fn id(file: &OwnedHandle) -> Result<(u64, FileId)> {
    type Info = FILE_ID_INFO;
    let answer = ask::<{ size_of::<Info>() }>(file, FileIdInfo)?;
    let mut id = [0; 16];
    let at = offset_of!(Info, FileId);
    id.copy_from_slice(&answer.0[at..at + 16]);
    Ok((
        answer.i64(offset_of!(Info, VolumeSerialNumber)) as u64,
        FileId::new(u128::from_le_bytes(id)),
    ))
}

/// The path of an open file as Windows knows it, all links followed. `begin` says how it begins.
fn final_path(file: &OwnedHandle, begin: GETFINALPATHNAMEBYHANDLE_FLAGS) -> Option<Vec<u16>> {
    // As it was opened, because finding the true spelling needs rights to every folder above.
    let kind = GETFINALPATHNAMEBYHANDLE_FLAGS(begin.0 | FILE_NAME_OPENED.0);
    let mut path = vec![0u16; 512];
    loop {
        // SAFETY: Windows is told the size of the buffer.
        let length = unsafe {
            GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut path, kind) as usize
        };
        match length {
            0 => return None,
            _ if length < path.len() => {
                path.truncate(length);
                return Some(path);
            }
            _ => path.resize(length + 1, 0), // it said how much it needs
        }
    }
}

/// The key of a share. By its name and not by serial number: servers give the same number to several shares, and
/// moving from one to the other fails.
fn share_key(root: LocalPath) -> VolumeKey {
    VolumeKey::new(Location::Local(root).folder_key())
}

/// The key of the volume an open file is on. `None` if Windows can't tell.
fn volume_of(file: &OwnedHandle) -> Option<VolumeKey> {
    // `\\?\Volume{…}\` is what Windows itself tells volumes apart by. A serial number can be there twice, after a
    // disk was cloned.
    if let Some(path) = final_path(file, VOLUME_NAME_GUID) {
        let end = path.iter().position(|&unit| unit == b'}' as u16)?;
        let volume = String::from_utf16_lossy(&path[..=end]);
        return Some(VolumeKey::new(format!("disk:{}", volume.to_lowercase())));
    }
    // A link on a disk can lead to a share.
    let path = final_path(file, VOLUME_NAME_DOS);
    if let Some(path) = path.and_then(|path| LocalPath::from_utf16(&path))
        && path.is_unc()
    {
        return Some(share_key(path.root()));
    }
    // Disks in memory whose driver doesn't tell Windows about them have no name of that sort.
    if let Ok((serial, _)) = id(file) {
        return Some(VolumeKey::new(format!("disk:{serial:016x}")));
    }
    let mut serial = 0;
    // SAFETY: `serial` is a number of ours, and nothing else is asked for.
    unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(file.as_raw_handle()),
            None,
            Some(&mut serial),
            None,
            None,
            None,
        )
    }
    .ok()?;
    Some(VolumeKey::new(format!("disk:{serial:08x}")))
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
            // Only disks that Windows calls fixed have a bin. USB sticks and shares delete for good, and so does Explorer
            // on a letter that stands for a folder.
            recycle_bin: kind == DriveKind::Fixed && !places::is_substituted(&self.root),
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
            // The letter of a mapped drive is the same place as its share.
            return share_key(places::remote_of(&root).unwrap_or(root));
        }
        // An item is on the volume of the folder it is in, and so is a link, wherever it leads. For something that
        // isn't there yet that is the folder it would go into, and links to that are followed: things are created on
        // the other side.
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        let mut next = Some(path.clone());
        while let Some(path) = next {
            match open(&path, FILE_READ_ATTRIBUTES.0, flags) {
                // Never the folder above: another volume can be mounted here.
                Ok(file) => {
                    if let Some(key) = volume_of(&file) {
                        return key;
                    }
                    return VolumeKey::new(format!("unknown:{}", at.folder_key()));
                }
                // It is there and can't be opened. The one above knows only about the item itself.
                Err(e) if e.kind() != ErrorKind::NotFound && flags.0 == 0 => {
                    log::debug!("can't tell which volume {path} is on: {e}");
                    return VolumeKey::new(format!("unknown:{}", at.folder_key()));
                }
                Err(_) => {}
            }
            flags = FILE_FLAGS_AND_ATTRIBUTES(0);
            next = path.parent();
        }
        VolumeKey::new(Location::Local(root).folder_key())
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.list_with(at, &mut Vec::new(), cancel, sink)
    }

    fn list_with(
        &self,
        at: &Location,
        buffer: &mut Vec<u64>,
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
        self.read_folder(at, buffer, cancel, &mut |_, bytes, class| {
            let entries = listing::read(bytes, class);
            if entries.is_empty() {
                return ControlFlow::Continue(());
            }
            sink(entries)
        })
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        let path = path(at)?;
        if path.is_server() {
            return Ok(Entry {
                kind: Kind::Folder,
                ..Entry::new(path.name_or_root(), Kind::Folder)
            });
        }
        network::connect_drive_of(path).map_err(|e| e.at(at))?;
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

    fn open_write(&self, at: &Location, options: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        let sink = file_ops::FileSink::create(path(at)?, options).map_err(|e| e.at(at))?;
        Ok(Box::new(sink))
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        let path = path(at)?;
        fs::create_dir(path.to_path_buf())
            .map_err(|e| file_ops::why_refused(e.into(), path, path).at(at))
    }

    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()> {
        change(path(at)?, meta).map_err(|e| e.at(at))
    }

    fn delete(&self, at: &Location) -> Result<()> {
        file_ops::delete(path(at)?, false).map_err(|e| e.at(at))
    }

    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        let mut failed = Vec::new();
        for item in items {
            self.delete_tree(item, None, cancel, progress, &mut failed)?;
        }
        Ok(failed)
    }

    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()> {
        // It names the target itself where that is what is wrong.
        file_ops::rename(path(from)?, path(to)?, replace).map_err(|e| e.or_at(from))
    }
}

impl LocalBackend {
    /// Deletes an item with everything in it, but not what links in it lead to. `known` is its entry from a listing.
    fn delete_tree(
        &self,
        at: &Location,
        known: Option<&Entry>,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
        failed: &mut Vec<(Location, Error)>,
    ) -> Result<()> {
        cancel.check()?;
        let is_folder = match known {
            Some(entry) => Ok(entry.kind.is_container() && !entry.attrs.is_link()),
            None => self
                .stat(at)
                .map(|entry| entry.kind.is_container() && !entry.attrs.is_link()),
        };
        let before = failed.len();
        let result = is_folder.and_then(|is_folder| {
            if is_folder {
                let mut all = Vec::new();
                self.list(at, cancel, &mut |batch| {
                    all.extend(batch);
                    ControlFlow::Continue(())
                })?;
                for entry in &all {
                    match at.child(&entry.name, entry.kind) {
                        Some(child) => {
                            self.delete_tree(&child, Some(entry), cancel, progress, failed)?;
                        }
                        None => failed.push((at.clone(), Error::from(ErrorKind::Other))),
                    }
                }
            }
            // With something left in it, it can't go, and the reason is known already.
            if failed.len() > before {
                return Ok(());
            }
            file_ops::delete(path(at)?, false).map_err(|e| e.at(at))?;
            match progress(1, at) {
                ControlFlow::Continue(()) => Ok(()),
                ControlFlow::Break(()) => Err(Error::cancelled()),
            }
        });
        match result {
            Err(e) if e.is_cancelled() => Err(e),
            Err(e) => {
                failed.push((at.clone(), e));
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }
}

/// Sets times and attributes in one step, of the item itself if it is a link.
pub fn change(path: &LocalPath, meta: &Meta) -> Result<()> {
    let access = FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0;
    let file = open(path, access, FILE_FLAG_OPEN_REPARSE_POINT)?;
    // 0 leaves a value as it is, and less than that has meanings of its own.
    let time = |time: Option<Time>| time.map_or(0, |time| time.filetime().max(0));
    let mut info = FILE_BASIC_INFO {
        CreationTime: time(meta.created),
        LastWriteTime: time(meta.modified),
        ..Default::default()
    };
    if let Some(attrs) = meta.attrs {
        let settable = Meta::SETTABLE.bits();
        let (now, _) = attributes(&file)?;
        let wanted = (now & !settable) | (attrs.bits() & settable);
        info.FileAttributes = if wanted == 0 {
            FILE_ATTRIBUTE_NORMAL.0 // none of all
        } else {
            wanted
        };
    }
    // SAFETY: the structure belongs to the class, and its size is passed along.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            (&raw const info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(error)
}

/// Everything but the name, from the file itself.
pub fn about(file: &OwnedHandle) -> Result<Entry> {
    type Basic = FILE_BASIC_INFO;
    type Standard = FILE_STANDARD_INFO;
    let basic = ask::<{ size_of::<Basic>() }>(file, FileBasicInfo)?;
    let standard = ask::<{ size_of::<Standard>() }>(file, FileStandardInfo)?;
    // Some shares don't answer these two. Without them it is a file without a link and without an id.
    let tag = attributes(file).map_or(0, |(_, tag)| tag);
    let id = id(file).ok().map(|(_, id)| id);
    Ok(Facts {
        attributes: basic.u32(offset_of!(Basic, FileAttributes)),
        tag,
        size: standard.i64(offset_of!(Standard, EndOfFile)),
        allocated: Some(standard.i64(offset_of!(Standard, AllocationSize))),
        modified: basic.i64(offset_of!(Basic, LastWriteTime)),
        created: basic.i64(offset_of!(Basic, CreationTime)),
        id: id.filter(|id| id.get() != 0),
    }
    .entry())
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
        ..Facts {
            attributes: data.dwFileAttributes,
            tag: data.dwReserved0, // for items that have one
            size,
            allocated: None,
            modified: time(data.ftLastWriteTime),
            created: time(data.ftCreationTime),
            id: None,
        }
        .entry()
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
    let mut answer = Answer([0; size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()]);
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
    // SAFETY: the question is the structure for this code, and the sizes of both buffers are passed along.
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
    let penalty = offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty);
    asked.is_ok() && length as usize > penalty && answer.0[penalty] != 0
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        thread,
        time::{Duration, Instant},
    };
    use windows::Win32::System::Ioctl::{FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE};

    /// A folder that goes away with everything in it.
    struct Temp {
        folder: Location,
        disk: LocalBackend,
        temp: tempfile::TempDir,
    }

    impl Temp {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let folder = LocalPath::from_path(temp.path()).unwrap();
            Self {
                disk: LocalBackend::new(folder.root()),
                folder: Location::Local(folder),
                temp,
            }
        }

        fn at<'a>(&self, name: impl Into<NameRef<'a>>) -> Location {
            self.folder.child(name, Kind::File).unwrap()
        }

        /// Sorted by raw name, and how many batches they came in.
        fn list(&self, at: &Location) -> Result<(Vec<Entry>, usize)> {
            let (mut all, mut batches) = (Vec::new(), 0);
            self.disk.list(at, &Cancel::new(), &mut |batch| {
                batches += 1;
                all.extend(batch);
                ControlFlow::Continue(())
            })?;
            all.sort_by(|a, b| a.name.cmp(&b.name));
            Ok((all, batches))
        }

        /// What [`LocalBackend::list_usage`] says of each file, by name: bytes on the disk, id, size.
        fn usage(&self) -> Vec<(u64, Option<FileId>, u64)> {
            let mut all = Vec::new();
            let cancel = Cancel::new();
            let mut add = |entry| all.push(entry);
            self.disk
                .list_usage(&self.folder, &mut Vec::new(), &cancel, &mut add)
                .unwrap();
            all.sort_by(|a: &Entry, b| a.name.cmp(&b.name));
            all.iter()
                .map(|e| (e.allocated.unwrap(), e.id, e.size))
                .collect()
        }
    }

    fn real(at: &Location) -> std::path::PathBuf {
        at.local().unwrap().to_path_buf()
    }

    fn read(disk: &LocalBackend, at: &Location, range: Option<Range<u64>>) -> String {
        let mut text = String::new();
        let mut file = disk.open_read(at, range).unwrap();
        file.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn lists_reads_and_creates() {
        let t = Temp::new();
        assert_eq!(t.list(&t.folder).unwrap(), (vec![], 0));
        fs::write(real(&t.at("a.txt")), "0123456789").unwrap();
        t.disk.create_dir(&t.at("new")).unwrap();

        let (all, batches) = t.list(&t.folder).unwrap();
        assert_eq!((all.len(), batches), (2, 1));
        let (file, folder) = (&all[0], &all[1]);
        assert_eq!((file.kind, file.size), (Kind::File, 10));
        assert_eq!(folder.kind, Kind::Folder);
        assert!(Time::now().since(file.modified).as_secs() < 60);
        assert!(file.id.is_some());
        assert_eq!(folder.allocated, None);
        for entry in &all {
            assert_eq!(&t.disk.stat(&t.at(entry.name.as_ref())).unwrap(), entry);
        }
        // Spelled as on the disk, however it was asked for.
        assert_eq!(t.disk.stat(&t.at("A.TXT")).unwrap().name, file.name);

        assert_eq!(read(&t.disk, &t.at("a.txt"), None), "0123456789");
        assert_eq!(read(&t.disk, &t.at("a.txt"), Some(3..6)), "345");
        assert_eq!(read(&t.disk, &t.at("a.txt"), Some(8..99)), "89");

        let caps = t.disk.caps();
        assert!(caps.write && caps.real_paths && caps.recycle_bin && !caps.remote);
        let volume = t.disk.volume(&t.at("a.txt"));
        assert_eq!(volume, t.disk.volume(&t.at("not there yet")));
        t.temp.close().unwrap();
    }

    #[test]
    fn says_what_is_wrong_and_where() {
        let t = Temp::new();
        let (file, folder) = (t.at("a.txt"), t.at("new"));
        fs::write(real(&file), "x").unwrap();
        t.disk.create_dir(&folder).unwrap();
        let missing = t.at("nope").child("x", Kind::File).unwrap();
        let read = |at| t.disk.open_read(at, None).map(|_| ()).unwrap_err();
        for (error, kind, code, at) in [
            (
                t.disk.create_dir(&folder).unwrap_err(),
                ErrorKind::AlreadyExists,
                183,
                &folder,
            ),
            (
                t.disk.create_dir(&missing).unwrap_err(),
                ErrorKind::NotFound,
                3,
                &missing,
            ),
            (
                t.disk.stat(&missing).unwrap_err(),
                ErrorKind::NotFound,
                3,
                &missing,
            ),
            (
                t.list(&missing).unwrap_err(),
                ErrorKind::NotFound,
                3,
                &missing,
            ),
            (read(&missing), ErrorKind::NotFound, 3, &missing),
            (t.list(&file).unwrap_err(), ErrorKind::Other, 267, &file),
        ] {
            assert_eq!(
                (error.kind(), error.code(), error.location()),
                (kind, Some(code), Some(at)),
                "{error}"
            );
        }

        // Somebody else has it and shares it with nobody.
        let _held = OpenOptions::new()
            .write(true)
            .share_mode(0)
            .open(real(&file))
            .unwrap();
        assert_eq!(read(&file).kind(), ErrorKind::InUse);
        assert_eq!(t.disk.stat(&file).unwrap().size, 1);
    }

    /// What storage analysis adds up is not the size: a file with a hole in it takes up next to nothing.
    #[test]
    fn bytes_on_the_disk() {
        let t = Temp::new();
        fs::write(real(&t.at("full")), vec![7; 300_000]).unwrap();
        let sparse = File::create(real(&t.at("sparse"))).unwrap();
        // SAFETY: this code takes and gives nothing.
        unsafe {
            let handle = HANDLE(sparse.as_raw_handle());
            DeviceIoControl(handle, FSCTL_SET_SPARSE, None, 0, None, 0, None, None).unwrap();
        }
        sparse.set_len(50_000_000).unwrap();
        drop(sparse);
        let (all, _) = t.list(&t.folder).unwrap();
        let numbers: Vec<_> = all.iter().map(|e| (e.size, e.allocated)).collect();
        let (full, full_size) = (numbers[0].1.unwrap(), numbers[0].0);
        assert_eq!((full_size, numbers[1].0), (300_000, 50_000_000));
        assert!((300_000..400_000).contains(&full), "{full}");
        assert!(numbers[1].1.unwrap() < 100_000, "{numbers:?}");
        for entry in &all {
            assert_eq!(&t.disk.stat(&t.at(entry.name.as_ref())).unwrap(), entry);
        }
    }

    #[test]
    fn times_and_attributes() {
        let t = Temp::new();
        let (file, folder) = (t.at("a.txt"), t.at("new"));
        fs::write(real(&file), "x").unwrap();
        t.disk.create_dir(&folder).unwrap();
        let (old, older) = (
            Time::from_unix(1_000_000_000, 0),
            Time::from_unix(900_000_000, 0),
        );
        for at in [&file, &folder] {
            let before = t.disk.stat(at).unwrap();
            let set = |meta: Meta| {
                t.disk.set_meta(at, &meta).unwrap();
                t.disk.stat(at).unwrap()
            };
            let times = Meta {
                modified: Some(old),
                created: Some(older),
                attrs: None,
            };
            let now = set(times);
            assert_eq!((now.modified, now.created), (old, older));
            assert_eq!(now.attrs, before.attrs);
            // Everything else that is passed along is left as it is.
            let attrs = Attrs::READ_ONLY | Attrs::HIDDEN | Attrs::COMPRESSED | Attrs::LINK;
            let now = set(Meta {
                attrs: Some(attrs),
                ..Default::default()
            });
            assert_eq!(now.attrs & Meta::SETTABLE, Attrs::READ_ONLY | Attrs::HIDDEN);
            assert_eq!(now.attrs - Meta::SETTABLE, before.attrs - Meta::SETTABLE);
            assert_eq!(now.modified, old);
            // "Change it anyway" on a read-only file, and all a copy takes over.
            let now = set(Meta::of(&before));
            assert_eq!(now, before);
            let none = set(Meta {
                attrs: Some(Attrs::empty()),
                ..Default::default()
            });
            assert_eq!(none.attrs & Meta::SETTABLE, Attrs::empty());
        }
        let missing = t.disk.set_meta(&t.at("nope"), &Meta::default());
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    }

    /// Which names are the same file is up to the tables in NTFS, and `bex-core` has a copy of them.
    #[test]
    fn letters_are_compared_as_windows_does() {
        use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
        // Every character that any of the two, or the standard library, has another case for.
        let odd = |c: &char| c.to_lowercase().ne([*c]) || c.to_uppercase().ne([*c]);
        let letters: Vec<[u16; 1]> = ('\u{1}'..'\u{FFFF}')
            .filter(odd)
            .map(|c| [c as u32 as u16])
            .collect();
        assert!(letters.len() > 2000);
        let names: Vec<Name> = letters.iter().map(|c| Name::from_utf16(c)).collect();
        let mut equal = 0;
        for (a, a_name) in letters.iter().zip(&names) {
            for (b, b_name) in letters.iter().zip(&names) {
                // SAFETY: two slices.
                let windows = unsafe { CompareStringOrdinal(a, b, true) } == CSTR_EQUAL;
                let ours = a_name.as_ref().eq_ignore_case(b_name.as_ref());
                assert_eq!(ours, windows, "{a_name:?} and {b_name:?}");
                equal += windows as usize;
            }
        }
        assert!(equal > letters.len() + 1500, "{equal}");
    }

    #[test]
    fn what_files_take() {
        let t = Temp::new();
        let text = "All work and no play makes Jack a dull boy. ".repeat(50_000);
        for name in ["plain", "lzx", "ntfs"] {
            fs::write(real(&t.at(name)), &text).unwrap();
        }
        fs::hard_link(real(&t.at("plain")), real(&t.at("plain too"))).unwrap();
        for (how, name) in [(&["/c", "/exe:lzx"][..], "lzx"), (&["/c"], "ntfs")] {
            // It doesn't know paths that start with `\\?\`, as ours do.
            let mut compact = std::process::Command::new("compact.exe");
            let done = compact.args(how).arg(t.temp.path().join(name)).output();
            assert!(done.unwrap().status.success());
        }
        let found = t.usage();
        let [
            (lzx, _, size),
            (ntfs, ..),
            (plain, id, _),
            (again, same_id, _),
        ] = found[..]
        else {
            panic!("{found:?}")
        };
        assert_eq!(size, text.len() as u64);
        assert!((1..100_000).contains(&lzx), "{lzx}");
        assert!((1..1_000_000).contains(&ntfs), "{ntfs}");
        assert!(plain >= size && plain == again && id == same_id);
        for (name, (allocated, ..)) in ["lzx", "ntfs", "plain", "plain too"].iter().zip(&found) {
            let asked = t.disk.stat_usage(&t.at(*name)).unwrap();
            assert_eq!(asked.allocated, Some(*allocated), "{name}");
        }
    }

    /// The way programs download: first the length, then the content, through a handle of its own. For a sparse file
    /// NTFS leaves the folder with what was true after the first step, or shortly after it.
    #[test]
    fn files_that_were_filled_later() {
        const LENGTH: u64 = 30_000_000;
        let t = Temp::new();
        for (name, code) in [
            ("compressed", FSCTL_SET_COMPRESSION),
            ("sparse", FSCTL_SET_SPARSE),
        ] {
            let file = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(real(&t.at(name)))
                .unwrap();
            let format = COMPRESSION_FORMAT_DEFAULT.0;
            let (input, size) = if code == FSCTL_SET_COMPRESSION {
                (Some((&raw const format).cast()), size_of_val(&format))
            } else {
                (None, 0)
            };
            // SAFETY: the first takes a number of this size, the second nothing, and both give nothing.
            unsafe {
                let handle = HANDLE(file.as_raw_handle());
                DeviceIoControl(handle, code, input, size as u32, None, 0, None, None).unwrap();
            }
            file.set_len(LENGTH).unwrap();
            drop(file);
            let mut file = File::options().write(true).open(real(&t.at(name))).unwrap();
            // Something that can't be compressed.
            let mut state = 1u32;
            let noise: Vec<u8> = std::iter::repeat_with(|| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .take(20_000_000)
            .collect();
            file.write_all(&noise).unwrap();
        }
        // A hole takes nothing until Windows has written out what came into it.
        let start = Instant::now();
        let mut usage = t.usage();
        while usage.iter().any(|file| file.0 < 20_000_000) && start.elapsed().as_secs() < 60 {
            thread::sleep(Duration::from_millis(10));
            usage = t.usage();
        }
        for (name, (allocated, _, size)) in ["compressed", "sparse"].iter().zip(&usage) {
            assert_eq!(*size, LENGTH, "{name}");
            assert!(*allocated >= 20_000_000, "{name}: {allocated}");
            // Opening the file gives the same.
            assert_eq!(allocated_at(t.at(*name).local().unwrap()), Some(*allocated));
        }
        assert!(usage[1].0 < 21_000_000, "the hole at the end takes nothing");
        let access = FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0;
        let folder = path(&t.folder).and_then(|at| open(at, access, FILE_FLAGS_AND_ATTRIBUTES(0)));
        let entry = t.disk.stat(&t.at("sparse")).unwrap();
        assert_eq!(
            allocated_in(&folder.unwrap(), &entry),
            Some(usage[1].0),
            "without opening it"
        );
    }

    #[test]
    fn stops_when_told() {
        let t = Temp::new();
        fs::write(real(&t.at("a.txt")), "x").unwrap();
        let cancel = Cancel::new();
        let mut asked = 0;
        t.disk
            .list(&t.folder, &cancel, &mut |_| {
                asked += 1;
                ControlFlow::Break(())
            })
            .unwrap();
        assert_eq!(asked, 1);
        let result = t.disk.list(&t.folder, &cancel, &mut |_| {
            cancel.cancel();
            ControlFlow::Continue(())
        });
        assert!(result.unwrap_err().is_cancelled());
    }

    /// Names that Windows programs can't handle, in a path that is longer than they can handle.
    #[test]
    fn odd_names_and_long_paths() {
        let t = Temp::new();
        let mut folder = t.folder.clone();
        for i in 0..6 {
            folder = folder
                .child(
                    format!("{i} {}", "long ".repeat(20) + "x").as_str(),
                    Kind::Folder,
                )
                .unwrap();
            t.disk.create_dir(&folder).unwrap();
        }
        assert!(folder.local().unwrap().utf16_len() > 600);

        let mut names: Vec<Name> = [
            "CON",
            "nul.txt",
            "trailing dot.",
            "trailing space ",
            " leading",
            "דוח \u{202E}fdp",
            "👨‍👩‍👧",
        ]
        .map(Name::from)
        .to_vec();
        names.push(Name::from_utf16(&[0xD83D, b'x' as u16, 0xDC00])); // not valid UTF-16
        names.push("ש".repeat(255).as_str().into());
        for (i, name) in names.iter().enumerate() {
            let at = folder.child(name.as_ref(), Kind::File).unwrap();
            if i % 2 == 0 {
                t.disk.create_dir(&at).unwrap();
            } else {
                fs::write(real(&at), "text").unwrap();
                assert_eq!(read(&t.disk, &at, Some(1..3)), "ex");
            }
        }
        let (all, _) = t.list(&folder).unwrap();
        names.sort();
        assert_eq!(
            all.iter().map(|e| &e.name).collect::<Vec<_>>(),
            names.iter().collect::<Vec<_>>()
        );
        for entry in &all {
            let at = folder.child(entry.name.as_ref(), Kind::File).unwrap();
            assert_eq!(&t.disk.stat(&at).unwrap(), entry);
        }
        t.temp.close().unwrap();
    }

    /// More than one call to Windows brings, and nothing twice or missing at the seams.
    #[test]
    fn a_long_listing_comes_in_pieces() {
        let t = Temp::new();
        let name = |i: usize| format!("{i:03} {}", "n".repeat(i % 200));
        for i in 0..700 {
            fs::write(real(&t.at(name(i).as_str())), "").unwrap();
        }
        let (all, batches) = t.list(&t.folder).unwrap();
        assert!(batches > 1);
        assert_eq!(all.len(), 700);
        for (i, entry) in all.iter().enumerate() {
            assert_eq!(entry.name, Name::from(name(i).as_str()));
            assert_eq!(entry.attrs, Attrs::ARCHIVE);
        }
    }

    #[test]
    fn a_junction_is_a_folder_somewhere_else() {
        let t = Temp::new();
        t.disk.create_dir(&t.at("target")).unwrap();
        fs::write(real(&t.at("target")).join("inside"), "").unwrap();
        // `cmd` can't use the prefix of our paths.
        let shell = |name: &str| t.temp.path().join(name);
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([shell("link"), shell("target")])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");

        let link = t.disk.stat(&t.at("link")).unwrap();
        assert_eq!(link.kind, Kind::Folder);
        assert!(link.attrs.contains(Attrs::JUNCTION));
        assert_eq!(
            t.list(&t.at("link")).unwrap(),
            t.list(&t.at("target")).unwrap()
        );
        assert_eq!(t.disk.volume(&t.at("link")), t.disk.volume(&t.folder));

        // Its target goes away: it can still be seen, and entering it says why not.
        fs::remove_dir_all(shell("target")).unwrap();
        assert_eq!(t.disk.stat(&t.at("link")).unwrap(), link);
        assert_eq!(
            t.list(&t.at("link")).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }
}
