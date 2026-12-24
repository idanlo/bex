//! Moves, copies and deletes on disks and shares (windows-shell.md, section 8).

use std::{
    any::Any,
    ffi::c_void,
    fs::File,
    io::{self, Write},
    ops::ControlFlow,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, OwnedHandle},
    },
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

use bex_core::{
    backend::{Meta, Sink, WriteOpts},
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::JobCtl,
    name::NameRef,
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            IO::DeviceIoControl,
            Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
            RestartManager::*,
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::{
    disk::{about, attributes, change, id, open},
    error, file_operation, pcwstr, places, text,
};
use crate::{AdminTask, DriveKind, FastOps, Owner, fast_ops::PARTIAL_SUFFIX};

/// Windows' own copy engine, `MoveFileEx`, and deleting by handle.
pub struct WindowsFileOps;

type OnProgress<'a> = &'a mut dyn FnMut(u64) -> ControlFlow<()>;

/// From this size on, a copy goes around the file cache. Below it, the cache is quicker.
const UNBUFFERED: u64 = 256 << 20;

/// Compressing these again on the way to a server only costs time.
const COMPRESSED: [&str; 28] = [
    "7z", "aac", "avi", "avif", "bz2", "cab", "docx", "flac", "gif", "gz", "heic", "jpeg", "jpg",
    "m4a", "m4v", "mkv", "mov", "mp3", "mp4", "ogg", "png", "pptx", "rar", "webm", "webp", "xlsx",
    "xz", "zip",
];

impl FastOps for WindowsFileOps {
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        rename(from, to, replace)
    }

    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: OnProgress<'_>,
    ) -> Result<()> {
        let (size, attrs) = size_and_attributes(from)?;
        self.copy_as(from, size, attrs, to, replace, job, progress)
    }

    fn copy_known(
        &self,
        from: &LocalPath,
        known: &Entry,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: OnProgress<'_>,
    ) -> Result<()> {
        self.copy_as(from, known.size, known.attrs, to, replace, job, progress)
    }

    fn copy_link(&self, from: &LocalPath, to: &LocalPath) -> Result<()> {
        copy_link(from, to)
    }

    fn is_link(&self, path: &LocalPath) -> Result<bool> {
        let file = open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)?;
        let (attributes, tag) = attributes(&file)?;
        Ok(Attrs::from_windows(attributes, tag).is_link())
    }

    fn may_delete(&self, path: &LocalPath) -> Result<()> {
        open(path, DELETE.0, FILE_FLAG_OPEN_REPARSE_POINT).map(drop)
    }

    fn delete(&self, path: &LocalPath) -> Result<()> {
        delete(path, true)
    }

    fn delete_original(&self, path: &LocalPath, known: &Entry, copy: &LocalPath) -> Result<()> {
        let file = open(
            path,
            DELETE.0 | FILE_READ_ATTRIBUTES.0,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        // With the right to date it: a second handle would cost each file that goes to a server more round trips.
        let look = |access| open(copy, access, FILE_FLAG_OPEN_REPARSE_POINT);
        let copy = look(FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0)
            // There are folders where people may add files and not change them.
            .or_else(|e| match e.kind() {
                ErrorKind::AccessDenied => look(FILE_READ_ATTRIBUTES.0),
                _ => Err(e),
            })
            // Not `NotFound`, which would read as if the file itself had gone.
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => ErrorKind::Changed.into(),
                _ => e,
            })?;
        if same_file(&file, &copy)? {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let (now, copied) = (about(&file)?, about(&copy)?);
        // The date of the copy tells that it was made of what is there now. FAT and some servers round it, so the
        // listing counts as well.
        let is = |entry: &Entry| (entry.size, entry.modified);
        if now.size != copied.size || is(&now) != is(&copied) && is(&now) != is(known) {
            return Err(ErrorKind::Changed.into());
        }
        if now.created.is_known() && now.created != copied.created {
            // 0 leaves the other values as they are.
            let created = FILE_BASIC_INFO {
                CreationTime: now.created.filetime().max(0),
                ..Default::default()
            };
            if let Err(e) = set(&copy, FileBasicInfo, &created) {
                log::debug!("a moved file is new from today: {e}"); // no reason to keep both
            }
        }
        // By the same handle, so there is no moment in between.
        delete_open(&file, path, true)
    }

    fn is_same(&self, a: &LocalPath, b: &LocalPath) -> Result<bool> {
        let (a, b) = (follow(a)?, follow(b)?);
        let (a_path, b_path) = (real_path(&a)?, real_path(&b)?);
        Ok(a_path.is_same(&b_path) || has_two_names(&a_path, &b_path) && same_file(&a, &b)?)
    }

    fn is_inside(&self, place: &LocalPath, folder: &LocalPath) -> Result<bool> {
        let (at, folder) = (follow(place)?, follow(folder)?);
        let (place, folder_path) = (real_path(&at)?, real_path(&folder)?);
        if place.is_inside(&folder_path) {
            return Ok(true);
        }
        // Mostly they are on different disks, and one question to each has settled it.
        if !has_two_names(&place, &folder_path) || !same_volume(&at, &folder) {
            return Ok(false);
        }
        // Up to the share. Above it is the server, which is no folder. One that can't be opened says nothing.
        let above = std::iter::successors(Some(place), |at| at.parent().filter(|_| !at.is_root()));
        for at in above {
            if let Ok(at) = follow(&at)
                && same_file(&at, &folder)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn used_by(&self, path: &LocalPath) -> Vec<String> {
        used_by(path)
    }

    fn as_administrator(&self, owner: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
        file_operation::as_administrator(owner, tasks)
    }
}

impl WindowsFileOps {
    #[allow(clippy::too_many_arguments)] // one call site each, and every one of them is needed
    fn copy_as(
        &self,
        from: &LocalPath,
        size: u64,
        attrs: Attrs,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: OnProgress<'_>,
    ) -> Result<()> {
        // Waiting in here is how a pause works. Windows has its own, which ends the call and keeps the partial file.
        let mut step = |bytes| {
            if job.checkpoint().is_err() {
                return ControlFlow::Break(());
            }
            progress(bytes)
        };
        copy(from, size, attrs, to, replace, &mut step)
    }
}

fn size_and_attributes(path: &LocalPath) -> Result<(u64, Attrs)> {
    let path = path.to_win32();
    let mut about = WIN32_FILE_ATTRIBUTE_DATA::default();
    // SAFETY: `path` ends with a zero, and the structure is the one of this level.
    unsafe {
        GetFileAttributesExW(
            pcwstr(&path),
            GetFileExInfoStandard,
            (&raw mut about).cast(),
        )
    }
    .map_err(error)?;
    let size = (about.nFileSizeHigh as u64) << 32 | about.nFileSizeLow as u64;
    Ok((size, Attrs::from_windows(about.dwFileAttributes, 0)))
}

/// The name for new content of `to` until it is complete. Stays under 255 units.
pub fn partial_of(to: &LocalPath) -> Result<LocalPath> {
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(Error::other("a drive can't be written like a file"));
    };
    let mut units = name.to_utf16();
    units.truncate(255 - PARTIAL_SUFFIX.len());
    // Half a character at the end is a valid name on Windows, and this one is gone soon.
    units.extend(PARTIAL_SUFFIX.encode_utf16());
    folder
        .join(&bex_core::name::Name::from_utf16(&units))
        .ok_or_else(|| ErrorKind::NotFound.into())
}

fn copy(
    from: &LocalPath,
    size: u64,
    attrs: Attrs,
    to: &LocalPath,
    replace: bool,
    step: OnProgress<'_>,
) -> Result<()> {
    let mut flags = COPYFILE_FLAGS(0);
    let remote = [from, to].map(|p| places::drive_kind(&p.root()) == DriveKind::Network);
    if remote == [false, false] && size >= UNBUFFERED {
        flags |= COPY_FILE_NO_BUFFERING;
    }
    if remote.contains(&true) && !is_compressed(from) {
        flags |= COPY_FILE_REQUEST_COMPRESSED_TRAFFIC;
    }
    if attrs.contains(Attrs::SPARSE) {
        flags |= COPY_FILE_ENABLE_SPARSE_COPY;
    }
    if !replace {
        return copy_file_2(from, to, flags | COPY_FILE_FAIL_IF_EXISTS, step)
            .map_err(|e| too_large(e, size, to));
    }
    // Find out now what would stop the last step, and not after 20 GB.
    can_replace(to)?;
    let partial = partial_of(to)?;
    copy_file_2(from, &partial, flags, step).map_err(|e| too_large(e, size, to))?;
    rename(&partial, to, true).inspect_err(|_| {
        let _ = delete(&partial, true);
    })
}

/// FAT32 ends at 4 GB for a file, and says that the disk is full. Then no amount of tidying up would help.
fn too_large(refused: Error, size: u64, to: &LocalPath) -> Error {
    if refused.kind() != ErrorKind::NoSpace || size <= u32::MAX as u64 {
        return refused;
    }
    let path = to.to_win32();
    let (mut mount, mut system) = ([0u16; 512], [0u16; 32]);
    // SAFETY: the texts end with a zero, and Windows is told the size of the buffers.
    let asked = unsafe {
        GetVolumePathNameW(pcwstr(&path), &mut mount).and_then(|()| {
            let mount = PCWSTR(mount.as_ptr());
            GetVolumeInformationW(mount, None, None, None, None, Some(&mut system))
        })
    };
    if asked.is_ok() && text(&system).starts_with("FAT") {
        return Error::from_windows(ERROR_FILE_TOO_LARGE.0);
    }
    refused
}

fn is_compressed(path: &LocalPath) -> bool {
    let ext = path.file_name().map_or(&[][..], NameRef::extension);
    COMPRESSED
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known.as_bytes()))
}

struct Callback<'a> {
    step: OnProgress<'a>,
    /// A panic must not run into Windows' code. It is carried around it.
    panic: Option<Box<dyn Any + Send>>,
}

/// Also for the smallest files: reading and writing them ourselves took four times as long in the VM (5,000 files on
/// eight threads, 5.0 s against 1.2 s), with streams, dates and attributes still to do.
fn copy_file_2(
    from: &LocalPath,
    to: &LocalPath,
    flags: COPYFILE_FLAGS,
    step: OnProgress<'_>,
) -> Result<()> {
    /// Windows calls this on the thread that copies, before the first chunk, after each, and between streams.
    unsafe extern "system" fn told(
        message: *const COPYFILE2_MESSAGE,
        context: *const c_void,
    ) -> COPYFILE2_MESSAGE_ACTION {
        // SAFETY: Windows passes a message that is valid during the call, and the context we gave it: the `Callback`
        // below, which outlives the copy and which nobody else touches meanwhile.
        let (message, callback) =
            unsafe { (&*message, &mut *context.cast_mut().cast::<Callback<'_>>()) };
        let done = match message.Type {
            // SAFETY: the type says which member of the union is set.
            COPYFILE2_CALLBACK_CHUNK_FINISHED => unsafe {
                message.Info.ChunkFinished.uliTotalBytesTransferred
            },
            COPYFILE2_CALLBACK_STREAM_STARTED | COPYFILE2_CALLBACK_CHUNK_STARTED => {
                return COPYFILE2_PROGRESS_CONTINUE;
            }
            _ => return COPYFILE2_PROGRESS_CONTINUE,
        };
        match catch_unwind(AssertUnwindSafe(|| (callback.step)(done))) {
            Ok(ControlFlow::Continue(())) => COPYFILE2_PROGRESS_CONTINUE,
            Ok(ControlFlow::Break(())) => COPYFILE2_PROGRESS_CANCEL, // deletes the partial file
            Err(panic) => {
                callback.panic = Some(panic);
                COPYFILE2_PROGRESS_CANCEL
            }
        }
    }
    let (from, to) = (from.to_win32(), to.to_win32());
    let mut callback = Callback { step, panic: None };
    let options = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: flags,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(told),
        pvCallbackContext: (&raw mut callback).cast(),
    };
    // SAFETY: both paths end with a zero. The options and what they point to live until the call returns.
    let mut result = unsafe { CopyFile2(pcwstr(&from), pcwstr(&to), Some(&options)) };
    // The flags that only make it quicker are younger than Windows 10.
    let extra = COPY_FILE_REQUEST_COMPRESSED_TRAFFIC | COPY_FILE_ENABLE_SPARSE_COPY;
    if let Err(e) = &result
        && WIN32_ERROR::from_error(e) == Some(ERROR_INVALID_PARAMETER)
        && flags.0 & extra.0 != 0
    {
        let options = COPYFILE2_EXTENDED_PARAMETERS {
            dwCopyFlags: COPYFILE_FLAGS(flags.0 & !extra.0),
            ..options
        };
        // SAFETY: as above.
        result = unsafe { CopyFile2(pcwstr(&from), pcwstr(&to), Some(&options)) };
    }
    if let Some(panic) = callback.panic {
        resume_unwind(panic);
    }
    let result = result.map_err(error);
    // Windows calls it "access denied" when the name belongs to a folder, not "exists" as for files.
    if result.as_ref().is_err_and(|e| e.kind() == ErrorKind::AccessDenied)
        // SAFETY: the text ends with a zero and lives until the call returns.
        && let attributes = unsafe { GetFileAttributesW(pcwstr(&to)) }
        && attributes != INVALID_FILE_ATTRIBUTES
        && attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    {
        return Err(Error::new(ErrorKind::AlreadyExists));
    }
    result
}

/// Moves within a volume. Tells "no permission" from "in use", for which Windows has one code here.
pub fn rename(from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
    let (old, new) = (from.to_win32(), to.to_win32());
    let flags = if replace {
        MOVEFILE_REPLACE_EXISTING
    } else {
        MOVE_FILE_FLAGS(0)
    };
    // SAFETY: both texts end with a zero and live until the call returns.
    let Err(e) = (unsafe { MoveFileExW(pcwstr(&old), pcwstr(&new), flags) }) else {
        return Ok(());
    };
    let refused = error(e);
    if refused.kind() != ErrorKind::AccessDenied {
        return Err(refused);
    }
    // A folder with an open file in it can't be moved, although the person may.
    let source = open(from, DELETE.0, FILE_FLAG_OPEN_REPARSE_POINT);
    if let Err(e) = &source
        && e.kind() == ErrorKind::InUse
    {
        return Err(e.clone());
    }
    let is_folder = source
        .and_then(|file| attributes(&file))
        .is_ok_and(|a| a.0 & FILE_ATTRIBUTE_DIRECTORY.0 != 0);
    if is_folder && may_create_in(to) {
        return Err(Error::from_windows(ERROR_SHARING_VIOLATION.0));
    }
    if replace {
        can_replace(to)?;
    }
    Err(refused)
}

/// Whether the person may put something into the folder that `path` is in.
fn may_create_in(path: &LocalPath) -> bool {
    path.parent().is_some_and(|folder| {
        open(
            &folder,
            FILE_ADD_FILE.0 | FILE_ADD_SUBDIRECTORY.0,
            FILE_FLAGS_AND_ATTRIBUTES(0),
        )
        .is_ok()
    })
}

/// Fails with the reason why a file can't be replaced: open somewhere, read-only, a folder, no permission.
fn can_replace(path: &LocalPath) -> Result<()> {
    let file = match open(
        path,
        DELETE.0 | FILE_READ_ATTRIBUTES.0,
        FILE_FLAG_OPEN_REPARSE_POINT,
    ) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()), // gone meanwhile, so nothing is in the way
        Err(e) => return Err(e),
    };
    let about = attributes(&file)?.0;
    let refused = Error::from_windows(ERROR_ACCESS_DENIED.0);
    if about & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Err(refused);
    }
    if about & FILE_ATTRIBUTE_READONLY.0 != 0 {
        return Err(refused.with_reason(Reason::ReadOnly));
    }
    Ok(())
}

/// Sets one of the fixed-size information classes. `T` has to be its structure, which the callers in this file see to.
fn set<T>(file: &OwnedHandle, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> Result<()> {
    // SAFETY: Windows only reads, and is told how much there is. A wrong structure would give an error or a wrong
    // setting, but touches no other memory.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            class,
            (info as *const T).cast(),
            size_of::<T>() as u32,
        )
    }
    .map_err(error)
}

/// Deletes a file, a link or an empty folder, by handle: one way for all three, and links are never followed.
pub fn delete(path: &LocalPath, also_read_only: bool) -> Result<()> {
    let file = open(
        path,
        DELETE.0 | FILE_READ_ATTRIBUTES.0,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    delete_open(&file, path, also_read_only)
}

/// Deletes what is open. `path` is where it is.
fn delete_open(file: &OwnedHandle, path: &LocalPath, also_read_only: bool) -> Result<()> {
    // POSIX: the name is gone at once, even if somebody still reads the file. Without it, the folder around it could
    // not be deleted until they stop.
    let mut flags = FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0;
    if also_read_only {
        flags |= FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0;
    }
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(flags),
    };
    let modern = set(file, FileDispositionInfoEx, &info);
    let refused = match modern {
        Ok(()) => return Ok(()),
        // FAT, and servers that don't know the call.
        Err(e) if matches!(e.code(), Some(1 | 50 | 87 | 124)) => {
            let about = attributes(file)?.0;
            let read_only = about & FILE_ATTRIBUTE_READONLY.0 != 0;
            if read_only && also_read_only {
                set_read_only(path, false)?;
            }
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            match set(file, FileDispositionInfo, &info) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if read_only && also_read_only {
                        let _ = set_read_only(path, true);
                    }
                    e
                }
            }
        }
        Err(e) => e,
    };
    if refused.kind() != ErrorKind::AccessDenied {
        return Err(refused);
    }
    // We have the right to delete it, or it would not have been opened like this. So it is read-only, or a program that
    // runs.
    let about = attributes(file).map_or(0, |a| a.0);
    if about & FILE_ATTRIBUTE_READONLY.0 != 0 && !also_read_only {
        return Err(refused.with_reason(Reason::ReadOnly));
    }
    if about & (FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
        return Err(Error::from_windows(ERROR_SHARING_VIOLATION.0));
    }
    Err(refused)
}

fn set_read_only(path: &LocalPath, on: bool) -> Result<()> {
    let (attributes, tag) = attributes(&open(
        path,
        FILE_READ_ATTRIBUTES.0,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?)?;
    let mut attrs = Attrs::from_windows(attributes, tag);
    attrs.set(Attrs::READ_ONLY, on);
    let meta = Meta {
        attrs: Some(attrs),
        ..Meta::default()
    };
    change(path, &meta)
}

const MOUNT_POINT: u32 = 0xA000_0003;
const SYMLINK: u32 = 0xA000_000C;

fn copy_link(from: &LocalPath, to: &LocalPath) -> Result<()> {
    let source = open(from, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)?;
    let is_folder = attributes(&source)?.0 & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let mut data = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut length = 0;
    // SAFETY: Windows writes at most as many bytes as the buffer has.
    unsafe {
        DeviceIoControl(
            HANDLE(source.as_raw_handle()),
            FSCTL_GET_REPARSE_POINT,
            None,
            0,
            Some(data.as_mut_ptr().cast()),
            data.len() as u32,
            Some(&mut length),
            None,
        )
    }
    .map_err(error)?;
    data.truncate(length as usize);
    let target = to.to_win32();
    match u32_at(&data, 0) {
        Some(SYMLINK) => {
            let leads_to =
                symlink_target(&data).ok_or_else(|| Error::other("the link can't be read"))?;
            let mut flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE; // works in developer mode
            if is_folder {
                flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
            }
            // SAFETY: both texts end with a zero and live until the call returns.
            if unsafe { CreateSymbolicLinkW(pcwstr(&target), pcwstr(&leads_to), flags) } {
                Ok(())
            } else {
                Err(error(windows::core::Error::from_thread()))
            }
        }
        Some(MOUNT_POINT) => {
            // SAFETY: the text ends with a zero.
            unsafe { CreateDirectoryW(pcwstr(&target), None) }.map_err(error)?;
            let made = open(to, FILE_WRITE_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT).and_then(
                |folder| {
                    // SAFETY: Windows only reads the buffer, and is told its length.
                    unsafe {
                        DeviceIoControl(
                            HANDLE(folder.as_raw_handle()),
                            FSCTL_SET_REPARSE_POINT,
                            Some(data.as_ptr().cast()),
                            data.len() as u32,
                            None,
                            0,
                            None,
                            None,
                        )
                    }
                    // The folder was made, so it isn't the person who may not. Servers don't take links from others.
                    .map_err(|_| Error::unsupported())
                },
            );
            made.inspect_err(|_| {
                let _ = delete(to, false);
            })
        }
        _ => Err(Error::unsupported()),
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// What a symbolic link says, relative or not, ending with a zero.
///
/// The layout is `REPARSE_DATA_BUFFER`: tag, length, reserved, then offset and length of the substitute name and of the
/// one to print, flags, and the text both point into.
fn symlink_target(data: &[u8]) -> Option<Vec<u16>> {
    const TEXT: usize = 20;
    let read = |at: usize| {
        let (offset, length) = (u16_at(data, at)? as usize, u16_at(data, at + 2)? as usize);
        let bytes = data.get(TEXT + offset..TEXT + offset + length)?;
        let units: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        (!units.is_empty()).then_some(units)
    };
    // The substitute name is what counts, the other is for people and may be missing. `\??\C:\x` is how the kernel
    // writes `\\?\C:\x`.
    let mut units = read(12).or_else(|| read(8))?;
    const KERNEL: [u16; 4] = [b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16];
    if units.starts_with(&KERNEL) {
        units[1] = b'\\' as u16;
    }
    units.push(0);
    Some(units)
}

/// Opens what a path leads to, for questions about it.
fn follow(path: &LocalPath) -> Result<OwnedHandle> {
    open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAGS_AND_ATTRIBUTES(0))
}

/// The path of an open file with links, mapped letters and substituted drives resolved.
fn real_path(file: &OwnedHandle) -> Result<LocalPath> {
    let mut buffer = vec![0u16; 1024];
    loop {
        // SAFETY: the handle is open, and Windows is told the size of the buffer.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(file.as_raw_handle()),
                &mut buffer,
                GETFINALPATHNAMEBYHANDLE_FLAGS(0),
            )
        } as usize;
        if length == 0 {
            return Err(error(windows::core::Error::from_thread()));
        }
        if let Some(found) = buffer.get(..length) {
            return LocalPath::from_utf16(found)
                .ok_or_else(|| Error::other("Windows gave a path that isn't one"));
        }
        buffer.resize(length + 1, 0); // the length that is needed
    }
}

/// Whether two real paths could still lead to one place: `\\server\x`, `\\server.company.com\x` and `\\10.0.0.7\x` do,
/// and so does the drive behind a share of this PC. On one root, the paths have settled it.
fn has_two_names(a: &LocalPath, b: &LocalPath) -> bool {
    (a.is_unc() || b.is_unc()) && !a.root().is_same(&b.root())
}

/// `false` only if it is certain.
fn same_volume(a: &OwnedHandle, b: &OwnedHandle) -> bool {
    match (id(a), id(b)) {
        (Ok(a), Ok(b)) => a.0 == b.0,
        _ => old_id(a).zip(old_id(b)).is_none_or(|(a, b)| a.0 == b.0),
    }
}

/// Whether two open files are the same one. Servers pass on the numbers of their disk. A cloned disk has the same ones,
/// but then only a file that nobody has touched since would be mistaken for the other.
fn same_file(a: &OwnedHandle, b: &OwnedHandle) -> Result<bool> {
    let same_id = match (id(a), id(b)) {
        (Ok(a), Ok(b)) if a.1.get() != 0 && b.1.get() != 0 => a == b,
        // Older servers know only the shorter ones.
        _ => match (old_id(a), old_id(b)) {
            (Some(a), Some(b)) if a.1 != 0 && b.1 != 0 => a == b,
            // Nobody can tell. Two files that lie at the same place on two servers count as one: that costs a question,
            // and the other mistake would cost the file.
            _ => same_place(&real_path(a)?, &real_path(b)?),
        },
    };
    let is = |file| about(file).map(|e| (e.kind, e.size, e.modified, e.created));
    Ok(same_id && is(a)? == is(b)?)
}

/// Whether two paths on servers differ in nothing but the name of the server.
fn same_place(a: &LocalPath, b: &LocalPath) -> bool {
    let (Some(a_share), Some(b_share)) = (a.share(), b.share()) else {
        return false;
    };
    a.is_unc()
        && b.is_unc()
        && a_share.eq_ignore_case(b_share)
        && a.components().count() == b.components().count()
        && a.components()
            .zip(b.components())
            .all(|(a, b)| a.eq_ignore_case(b))
}

/// Serial number of the volume, and the file's index on it.
fn old_id(file: &OwnedHandle) -> Option<(u32, u64)> {
    let mut answer = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open, and the structure is the one this call fills.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut answer) }.ok()?;
    let index = (answer.nFileIndexHigh as u64) << 32 | answer.nFileIndexLow as u64;
    Some((answer.dwVolumeSerialNumber, index))
}

fn used_by(path: &LocalPath) -> Vec<String> {
    let mut session = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: the key has the length that is asked for.
    if unsafe { RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())) } != ERROR_SUCCESS {
        return Vec::new();
    }
    // The Restart Manager doesn't take the prefix for long paths.
    let file = path.to_shell();
    let mut programs = vec![RM_PROCESS_INFO::default(); 8];
    let (mut needed, mut count, mut reasons) = (0, programs.len() as u32, 0);
    // SAFETY: the path ends with a zero, `count` is the length of the list, and the session is ended at the end.
    let listed = unsafe {
        let asked = RmRegisterResources(session, Some(&[pcwstr(&file)]), None, None);
        let listed = if asked == ERROR_SUCCESS {
            RmGetList(
                session,
                &mut needed,
                &mut count,
                Some(programs.as_mut_ptr()),
                &mut reasons,
            )
        } else {
            asked
        };
        let _ = RmEndSession(session);
        listed
    };
    // MORE_DATA: more than eight programs. The first ones are not filled in then, and nobody would read them all.
    if listed != ERROR_SUCCESS {
        return Vec::new();
    }
    programs.truncate(count as usize);
    let mut names: Vec<String> = programs.iter().map(|p| text(&p.strAppName)).collect();
    names.retain(|name| !name.is_empty());
    names.dedup();
    names
}

/// Writes a new file under another name and gives it its own on `commit`.
pub struct FileSink {
    file: Option<File>,
    partial: LocalPath,
    to: LocalPath,
    replace: bool,
    modified: Option<Time>,
}

impl FileSink {
    pub fn create(to: &LocalPath, options: &WriteOpts) -> Result<Self> {
        if options.replace {
            can_replace(to)?;
        } else if open(to, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT).is_ok() {
            // `commit` finds out too. This is so that nobody downloads 10 GB for nothing.
            return Err(Error::from_windows(ERROR_FILE_EXISTS.0));
        }
        let partial = partial_of(to)?;
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(FILE_SHARE_READ.0) // two at once would mix their content
            .open(partial.to_path_buf())?;
        let sink = Self {
            file: Some(file),
            partial,
            to: to.clone(),
            replace: options.replace,
            modified: options.modified,
        };
        // Reserves the room, so that a full disk is noticed now. Not worth a call for small files.
        if let (Some(size), Some(file)) = (options.size_hint, &sink.file)
            && size > 1 << 20
        {
            file.set_len(size)
                .map_err(|e| too_large(e.into(), size, to))?;
            // What is written later stays, and `commit` cuts it to what really came.
        }
        Ok(sink)
    }

    fn file(&mut self) -> io::Result<&mut File> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("the file is closed"))
    }
}

impl Write for FileSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.file()?.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(()) // `commit` closes the file, and nothing is buffered here
    }
}

impl Sink for FileSink {
    fn commit(mut self: Box<Self>) -> Result<()> {
        let file = self.file()?;
        let end = io::Seek::stream_position(file)?;
        if file.metadata()?.len() != end {
            file.set_len(end)?;
        }
        if let Some(time) = self.modified.and_then(Time::to_system_time) {
            self.file()?.set_modified(time)?;
        }
        self.file = None; // closes it: an open file can't be renamed
        rename(&self.partial, &self.to, self.replace)?;
        self.partial = self.to.clone(); // nothing left to clean up
        Ok(())
    }
}

impl Drop for FileSink {
    fn drop(&mut self) {
        self.file = None;
        if self.partial != self.to {
            let _ = delete(&self.partial, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct Temp(tempfile::TempDir);

    impl Temp {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn at(&self, name: &str) -> LocalPath {
            LocalPath::from_path(&self.0.path().join(name)).unwrap()
        }

        fn file(&self, name: &str, content: &str) -> LocalPath {
            let at = self.at(name);
            fs::write(at.to_path_buf(), content).unwrap();
            at
        }
    }

    fn entry(path: &LocalPath) -> Entry {
        about(&follow(path).unwrap()).unwrap()
    }

    fn text(path: &LocalPath) -> Option<String> {
        fs::read_to_string(path.to_path_buf()).ok()
    }

    fn copy_of(from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        WindowsFileOps.copy(from, to, replace, &JobCtl::new(), &mut |_| {
            ControlFlow::Continue(())
        })
    }

    #[test]
    fn an_original_goes_only_if_the_copy_is_complete() {
        let t = Temp::new();
        let (from, to) = (t.file("a.txt", "one"), t.at("b.txt"));
        let created = Time::from_unix(1_000_000_000, 0);
        let meta = Meta {
            created: Some(created),
            ..Meta::default()
        };
        change(&from, &meta).unwrap();
        let known = entry(&from);
        let delete = || WindowsFileOps.delete_original(&from, &known, &to);
        assert_eq!(delete().unwrap_err().kind(), ErrorKind::Changed, "no copy");
        t.file("b.txt", "on");
        assert_eq!(delete().unwrap_err().kind(), ErrorKind::Changed, "a part");
        copy_of(&from, &to, true).unwrap();
        fs::write(from.to_path_buf(), "two").unwrap();
        assert_eq!(delete().unwrap_err().kind(), ErrorKind::Changed, "saved");
        assert_eq!(text(&from).as_deref(), Some("two"));
        // The date of a copy of what is there now is that of the original, whatever the listing said.
        copy_of(&from, &to, true).unwrap();
        let (original, copy) = (entry(&from), entry(&to));
        assert_eq!(original.created, created);
        assert_ne!(copy.created, created, "a copy is new");
        delete().unwrap();
        assert_eq!((text(&from), text(&to)), (None, Some("two".into())));
        // It has moved, so it is as old as it was. Nothing else about it has changed.
        assert_eq!(entry(&to), Entry { created, ..copy });
        // One file with two paths.
        let itself = WindowsFileOps.delete_original(&to, &entry(&to), &to);
        assert_eq!(itself.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert!(text(&to).is_some());
    }

    #[test]
    fn one_item_with_two_paths() {
        let t = Temp::new();
        let file = t.file("a.txt", "x");
        fs::hard_link(file.to_path_buf(), t.at("hard.txt").to_path_buf()).unwrap();
        let is_same = |a: &LocalPath, b: &LocalPath| WindowsFileOps.is_same(a, b).unwrap();
        assert!(is_same(&file, &t.at("A.TXT")));
        assert!(!is_same(&file, &t.at("hard.txt")), "they are two names");
        fs::create_dir_all(t.at(r"in\deep").to_path_buf()).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([t.0.path().join("link"), t.0.path().join("in")])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let is_inside = |a: &str, b: &str| WindowsFileOps.is_inside(&t.at(a), &t.at(b)).unwrap();
        assert!(is_same(&t.at("in"), &t.at("link")));
        assert!(is_inside(r"link\deep", "in") && is_inside("in", "link"));
        assert!(!is_inside("in", r"link\deep"));
        assert!(WindowsFileOps.is_same(&file, &t.at("nope")).is_err());
    }

    /// The administrative share is this disk under another name. Where it can't be reached there is nothing to test.
    #[test]
    fn a_share_of_this_pc_is_this_disk() {
        let t = Temp::new();
        let file = t.file("a.txt", "x");
        let other = t.file("b.txt", "x");
        fs::create_dir_all(t.at(r"in\deep").to_path_buf()).unwrap();
        let share = |path: &LocalPath, server: &str| {
            let text = path.display().into_owned();
            LocalPath::parse(&format!(r"\\{server}\{}${}", &text[..1], &text[2..])).unwrap()
        };
        let there = share(&file, "localhost");
        if let Err(e) = follow(&there) {
            eprintln!("skipped, there is no {there}: {e}");
            return;
        }
        let is_same = |a: &LocalPath, b: &LocalPath| WindowsFileOps.is_same(a, b).unwrap();
        assert!(is_same(&file, &there));
        assert!(is_same(&there, &share(&file, "127.0.0.1")));
        assert!(!is_same(&other, &there));
        let inside = |place: LocalPath| WindowsFileOps.is_inside(&place, &t.at("in")).unwrap();
        assert!(inside(share(&t.at(r"in\deep"), "localhost")));
        assert!(!inside(share(&t.at(""), "localhost")));
        // Moving it "to the share" would delete the only one.
        let refused = WindowsFileOps.delete_original(&file, &entry(&file), &there);
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert!(text(&file).is_some());
    }

    #[test]
    fn places_on_servers() {
        let same = |a, b| same_place(&LocalPath::parse(a).unwrap(), &LocalPath::parse(b).unwrap());
        assert!(same(r"\\files\team\a\b.txt", r"\\10.0.0.7\Team\A\b.txt"));
        assert!(!same(r"\\files\team\a\b.txt", r"\\10.0.0.7\team\b.txt"));
        assert!(!same(r"\\files\team\b.txt", r"\\10.0.0.7\other\b.txt"));
        assert!(!same(r"C:\team\b.txt", r"\\10.0.0.7\team\b.txt"));
    }

    #[test]
    fn a_read_only_file_is_not_replaced_and_not_deleted() {
        let t = Temp::new();
        let (new, old) = (t.file("new.txt", "new"), t.file("old.txt", "old"));
        set_read_only(&old, true).unwrap();
        let options = WriteOpts {
            replace: true,
            ..WriteOpts::default()
        };
        for refused in [
            copy_of(&new, &old, true),
            rename(&new, &old, true),
            FileSink::create(&old, &options).map(drop),
            delete(&old, false),
        ] {
            let e = refused.unwrap_err();
            assert_eq!(
                (e.kind(), e.reason()),
                (ErrorKind::AccessDenied, Some(Reason::ReadOnly))
            );
        }
        assert_eq!(text(&old).as_deref(), Some("old"));
        set_read_only(&old, false).unwrap();
        rename(&new, &old, true).unwrap();
        assert_eq!(text(&old).as_deref(), Some("new"));
        set_read_only(&old, true).unwrap();
        delete(&old, true).unwrap();
        assert_eq!(fs::read_dir(t.0.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_file_appears_when_it_is_complete() {
        let t = Temp::new();
        let at = t.at("a.txt");
        let options = WriteOpts {
            size_hint: Some(2 << 20),
            modified: Some(Time::from_unix(1_000_000_000, 0)),
            ..WriteOpts::default()
        };
        let names = || fs::read_dir(t.0.path()).unwrap().count();
        let mut sink = Box::new(FileSink::create(&at, &options).unwrap());
        sink.write_all(b"less than was said").unwrap();
        assert_eq!((text(&at), names()), (None, 1));
        sink.commit().unwrap();
        assert_eq!(text(&at).as_deref(), Some("less than was said"));
        assert_eq!(entry(&at).modified, Time::from_unix(1_000_000_000, 0));
        assert_eq!(
            FileSink::create(&at, &options)
                .map(drop)
                .unwrap_err()
                .kind(),
            ErrorKind::AlreadyExists
        );
        drop(FileSink::create(&t.at("b.txt"), &options).unwrap());
        assert_eq!(names(), 1, "one that is given up leaves nothing");
    }
}
