//! Moves, copies and deletes on disks and shares (windows-shell.md, section 8).

use std::{
    any::Any,
    ffi::c_void,
    fs::File,
    io::{self, Write},
    ops::ControlFlow,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, BorrowedHandle, OwnedHandle},
    },
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    time::Duration,
};

use parking_lot::Mutex;

use bex_core::{
    backend::{Meta, Sink, WriteOpts},
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::JobCtl,
    location::Location,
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
            SystemServices::FILE_NAMED_STREAMS,
            WindowsProgramming::{
                FILE_RENAME_FLAG_POSIX_SEMANTICS, FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::{
    disk::{about, attributes, change, id, open, open_sharing},
    error, file_operation, pcwstr, places, text,
};
use crate::{
    AdminTask, DriveKind, FastOps, Owner,
    fast_ops::{have_same_content, is_copy_of, partial_of},
    give_way::give_way,
    unfinished::{Note, is_gone},
};

/// Windows' own copy engine, `MoveFileEx`, and deleting by handle.
pub struct WindowsFileOps;

type OnProgress<'a> = &'a mut dyn FnMut(u64) -> ControlFlow<()>;

/// From this size on, a copy goes around the file cache. Below it, the cache is quicker.
const UNBUFFERED: u64 = 256 << 20;

/// Below this size, a copy is written under its own name (see [`doom`]), which saves a rename for each file. A larger one
/// takes long enough for somebody to look at it, or for the PC to lose power.
///
/// It leaves a gap: Windows makes the file a moment before [`doom`] can mark it. Of 20 copies of small files killed on
/// purpose, that left 91 empty files and 6 of the right size without their content. Another name for every file closes
/// it, but 3,000 small files then took 957 ms instead of 655, and 7.2 s instead of 2.2 on a share (Windows 11 VM). So
/// they are written down, and the next start of Bex deletes them ([`crate::unfinished`]).
const SMALL: u64 = 1 << 20;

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
        let what = Source::ask(from).map_err(|e| why_refused(e, from, to))?;
        self.copy_as(from, what, to, replace, job, progress)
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
        let what = Source {
            size: known.size,
            attrs: known.attrs,
            modified: known.modified,
        };
        self.copy_as(from, what, to, replace, job, progress)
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

    fn delete_original(
        &self,
        path: &LocalPath,
        known: &Entry,
        copy: &LocalPath,
        job: &JobCtl,
    ) -> Result<()> {
        see_it_gone(path, |alone| mark_original(path, known, copy, job, alone))
    }

    fn keeps_streams(&self, folder: &LocalPath) -> Result<bool> {
        Ok(volume(folder)?.flags & FILE_NAMED_STREAMS != 0)
    }

    fn has_streams(&self, path: &LocalPath) -> Result<bool> {
        has_streams(path)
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

    fn is_on_server(&self, path: &LocalPath) -> bool {
        places::drive_kind(&path.root()) == DriveKind::Network
    }

    fn may_add_to(&self, folder: &LocalPath) -> bool {
        open(folder, FILE_ADD_FILE.0, FILE_FLAGS_AND_ATTRIBUTES(0)).is_ok()
    }

    fn as_administrator(&self, owner: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
        // Another process does it, which can't ask our previews to close their files.
        give_way(|_| ());
        file_operation::as_administrator(owner, tasks)
    }
}

impl WindowsFileOps {
    #[allow(clippy::too_many_arguments)] // one call site each, and every one of them is needed
    fn copy_as(
        &self,
        from: &LocalPath,
        what: Source,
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
        copy(from, what, to, replace, &mut step).map_err(|e| why_refused(e, from, to))
    }
}

/// What matters about a file that is copied.
#[derive(Clone, Copy)]
struct Source {
    size: u64,
    attrs: Attrs,
    modified: Time,
}

impl Source {
    fn is_as(&self, known: &Self) -> bool {
        (self.size, self.modified) == (known.size, known.modified)
    }

    fn ask(path: &LocalPath) -> Result<Self> {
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
        let date = about.ftLastWriteTime;
        let date = (date.dwHighDateTime as u64) << 32 | date.dwLowDateTime as u64;
        Ok(Self {
            size: (about.nFileSizeHigh as u64) << 32 | about.nFileSizeLow as u64,
            attrs: Attrs::from_windows(about.dwFileAttributes, 0),
            modified: Time::from_filetime(date as i64),
        })
    }
}

/// Partial files that could not be deleted because their disk or server was gone. They go as soon as something else has
/// been copied to where they are.
static LEFT_BEHIND: Mutex<Vec<(LocalPath, Note)>> = Mutex::new(Vec::new());

fn drop_partial(partial: &LocalPath, note: Note) {
    if let Err(e) = delete(partial, true)
        && !is_gone(&e)
    {
        log::warn!("a partial file stays behind for now: {e}");
        // Still written down there, so the next start of Bex finds it if this one doesn't get to it.
        LEFT_BEHIND.lock().push((partial.clone(), note));
    }
}

fn drop_left_behind(beside: &LocalPath) {
    let ours: Vec<_> = {
        let mut left = LEFT_BEHIND.lock();
        if left.is_empty() {
            return;
        }
        let folder = beside.parent();
        left.extract_if(.., |(partial, _)| partial.parent() == folder)
            .collect()
    };
    for (partial, note) in ours {
        drop_partial(&partial, note);
    }
}

fn copy(
    from: &LocalPath,
    what: Source,
    to: &LocalPath,
    replace: bool,
    step: OnProgress<'_>,
) -> Result<()> {
    let Source {
        size,
        attrs,
        modified,
    } = what;
    let mut flags = COPY_FILE_FAIL_IF_EXISTS;
    let kinds = [from, to].map(|p| places::drive_kind(&p.root()));
    let remote = kinds.contains(&DriveKind::Network);
    if !remote && size >= UNBUFFERED {
        flags |= COPY_FILE_NO_BUFFERING;
    }
    if remote && !is_compressed(from) {
        flags |= COPY_FILE_REQUEST_COMPRESSED_TRAFFIC;
    }
    if attrs.contains(Attrs::SPARSE) {
        flags |= COPY_FILE_ENABLE_SPARSE_COPY;
    }
    if !replace && size < SMALL {
        let note = Note::own_name(to, size, modified);
        match copy_file_2(from, what, to, flags, Under::OwnName, step) {
            Err(Failed::NotThisWay) => {} // then the longer one
            Err(Failed::With(e)) => {
                note.end(&e);
                return Err(too_large(e, size, to));
            }
            Ok(_) => return Ok(()),
        }
    }
    // Find out now what would stop the last step, and not after 20 GB.
    if replace {
        can_replace(to)?;
    } else if open(to, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT).is_ok() {
        return Err(Error::from_windows(ERROR_FILE_EXISTS.0));
    }
    let partial = partial_of(to)?;
    let note = Note::partial(&partial, size, modified);
    let under = match kinds[1] {
        DriveKind::Network => Under::Partial(to, replace),
        _ => Under::PartialHeld(to, replace),
    };
    // Between here and its name the next start knows a file by when Bex was last at work. Small ones follow each other
    // quickly enough to tell.
    let complete = || {
        if size >= SMALL {
            note.complete(&partial, size, modified);
        }
    };
    let mut step = |done| {
        if done >= size {
            complete();
        }
        step(done)
    };
    let done = match copy_file_2(from, what, &partial, flags, under, &mut step) {
        Ok(Copied::Partial(Some(file))) => {
            complete();
            let given = spare(HANDLE(file.as_raw_handle()))
                .and_then(|()| give_name(file, &partial, to, replace));
            match given {
                Ok(()) => Ok(Copied::Named),
                Err(e) if e.kind() == ErrorKind::AccessDenied && is_free(to) => {
                    let _ = delete(&partial, true); // it is gone already unless the name was tried by path
                    Err(Failed::NotThisWay)
                }
                Err(e) => {
                    drop_partial(&partial, note);
                    return Err(e);
                }
            }
        }
        done => done,
    };
    match done {
        // Nothing is left under the name that was written down.
        Ok(Copied::Named) => {
            drop(note);
            drop_left_behind(to);
            return Ok(());
        }
        Ok(Copied::Partial(_)) => complete(),
        // The person may add files to this folder and not touch them again, which some shares are for. There is nothing
        // to replace then, and renaming would fail. Some servers only say so at the end, see [`take_name`].
        Err(Failed::NotThisWay) => {
            return match copy_file_2(from, what, to, flags, Under::OwnName, &mut step) {
                Ok(_) => Ok(()),
                Err(Failed::With(e)) => Err(too_large(e, size, to)),
                Err(Failed::NotThisWay) => Err(Error::from_windows(ERROR_ACCESS_DENIED.0)),
            };
        }
        Err(Failed::With(e)) => {
            // Windows has deleted it already, unless it couldn't reach it any more. Trying now would only take time.
            if e.kind() == ErrorKind::Offline {
                LEFT_BEHIND.lock().push((partial, note));
            } else {
                note.end(&e);
            }
            return Err(too_large(e, size, to));
        }
    }
    if let Err(e) = rename(&partial, to, replace) {
        drop_partial(&partial, note);
        return Err(e);
    }
    drop(note);
    drop_left_behind(to);
    Ok(())
}

/// The last step, with the file still open and just spared: these are two calls right after each other. By path, Windows
/// opens the file once more in between and asks what it is, which is long enough to be ended in the middle: that left
/// four files for each time Bex was killed while it replaced small ones.
fn give_name(file: OwnedHandle, partial: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    let has_its_name = take_name(handle, to, replace);
    if has_its_name.is_err() {
        let _ = doom(handle); // nobody may be able to when it is closed
    }
    drop(file);
    match has_its_name? {
        true => Ok(()),
        // Finds out why, and can replace a file that somebody reads.
        false => rename(partial, to, replace),
    }
}

struct Volume {
    /// `FILE_NAMED_STREAMS` and others.
    flags: u32,
    /// `NTFS`, `FAT32`, `exFAT`.
    system: String,
}

/// The volume that something is on.
fn volume(path: &LocalPath) -> Result<Volume> {
    let path = path.to_win32();
    let (mut mount, mut system, mut flags) = ([0u16; 512], [0u16; 32], 0);
    // SAFETY: the texts end with a zero, and Windows is told the size of the buffers.
    unsafe {
        GetVolumePathNameW(pcwstr(&path), &mut mount).map_err(error)?;
        let mount = PCWSTR(mount.as_ptr());
        GetVolumeInformationW(mount, None, None, None, Some(&mut flags), Some(&mut system))
            .map_err(error)?;
    }
    Ok(Volume {
        flags,
        system: text(&system),
    })
}

/// FAT32 ends at 4 GB for a file, and says that the disk is full. Then no amount of tidying up would help.
fn too_large(refused: Error, size: u64, to: &LocalPath) -> Error {
    if refused.kind() == ErrorKind::NoSpace
        && size > u32::MAX as u64
        && volume(to).is_ok_and(|volume| volume.system.starts_with("FAT"))
    {
        return Error::from_windows(ERROR_FILE_TOO_LARGE.0);
    }
    refused
}

/// Whether there is more in a file than its content and the mark of the web.
fn has_streams(path: &LocalPath) -> Result<bool> {
    let path = path.to_win32();
    let mut found = WIN32_FIND_STREAM_DATA::default();
    let data = (&raw mut found).cast();
    // SAFETY: the path ends with a zero, and Windows fills the structure of this level.
    let search = unsafe { FindFirstStreamW(pcwstr(&path), FindStreamInfoStandard, data, None) };
    let search = match search.map_err(error) {
        Ok(search) => search,
        // A folder without any, and a disk that doesn't know streams.
        Err(e) if matches!(e.code(), Some(38 | 1 | 50 | 87)) => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut has_more = false;
    loop {
        let name = text(&found.cStreamName);
        has_more |= !matches!(name.as_str(), "::$DATA" | ":Zone.Identifier:$DATA");
        // SAFETY: as above, and the search is open until it is closed below.
        if has_more || unsafe { FindNextStreamW(search, data) }.is_err() {
            break;
        }
    }
    // SAFETY: opened above and not used again.
    let _ = unsafe { FindClose(search) };
    Ok(has_more)
}

fn is_compressed(path: &LocalPath) -> bool {
    let ext = path.file_name().map_or(&[][..], NameRef::extension);
    COMPRESSED
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known.as_bytes()))
}

/// The name that content is written under.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Under<'a> {
    /// The final one. So the file has to be able to delete itself while it isn't complete.
    OwnName,
    /// One that says that it isn't complete. So it has to be possible to rename it. With the final one, and whether to
    /// replace what has that.
    Partial(&'a LocalPath, bool),
    /// The same, and on a disk of this PC the file stays open and doomed when Windows has finished with it. Whoever gets
    /// the handle has to [`spare`] it.
    PartialHeld(&'a LocalPath, bool),
}

/// What a finished copy is like.
enum Copied {
    /// It has its final name.
    Named,
    /// It has the one it was written under. With the file, if it is still open and doomed.
    Partial(Option<OwnedHandle>),
}

enum Failed {
    /// This disk, server or folder can't do what [`Under`] needs. Nothing is there.
    NotThisWay,
    With(Error),
}

/// Makes a new file disappear when its handle is closed, until [`spare`].
///
/// Windows closes it when Bex is killed, and a server does when the connection is lost. So half a file never stays, and
/// nobody can open it before it is complete. Fails on disks and servers that don't know it.
pub fn doom(file: HANDLE) -> Result<()> {
    let flags = FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0;
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(flags),
    };
    set_raw(file, FileDispositionInfoEx, &info).or_else(|_| {
        // FAT and older servers know only this one, which refuses read-only files.
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        set_raw(file, FileDispositionInfo, &info)
    })
}

pub fn spare(file: HANDLE) -> Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: false };
    set_raw(file, FileDispositionInfo, &info)
}

/// Whether an open file is on a server, whatever its path looks like. The PC knows that by itself.
fn is_remote(file: HANDLE) -> bool {
    let mut about = FILE_REMOTE_PROTOCOL_INFO::default();
    // SAFETY: Windows is told how much room there is. A handle that is closed is refused.
    unsafe {
        GetFileInformationByHandleEx(
            file,
            FileRemoteProtocolInfo,
            (&raw mut about).cast(),
            size_of_val(&about) as u32,
        )
    }
    .is_ok()
}

/// Gives a complete file its final name through a handle from before it was closed.
///
/// There are folders where people may add files and not change them, for handing something in. Whoever makes a file may
/// do everything with it until they close it. After that nobody could rename it there, nor delete it. It can't be known
/// before: a server isn't even asked whether a file may be deleted while the same PC has it open, because Windows says
/// by itself that it is in use.
///
/// `false` if it has to be done by path, after the file is closed: a server that can't do it like this, or a preview
/// that is in the way. After an error the file has to be doomed again, because nobody may be able to delete it later.
/// That is `AccessDenied` for a free name where not even the handle may rename, with the fewest rights to add a file.
fn take_name(file: HANDLE, name: &LocalPath, replace: bool) -> Result<bool> {
    let flags = match replace {
        true => FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
        false => 0,
    };
    let Err(refused) = rename_open(file, name, FileRenameInfo, flags) else {
        return Ok(true);
    };
    let is_free = is_free(name);
    if is_free && refused.kind() == ErrorKind::AccessDenied {
        return Err(refused);
    }
    if !is_free && replace {
        can_replace(name)?;
    } else if !is_free {
        return Err(Error::from_windows(ERROR_FILE_EXISTS.0));
    }
    log::debug!("a complete file is renamed after it is closed: {refused}");
    Ok(false)
}

fn is_free(name: &LocalPath) -> bool {
    open(name, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

struct Callback<'a> {
    step: OnProgress<'a>,
    /// A panic must not run into Windows' code. It is carried around it.
    panic: Option<Box<dyn Any + Send>>,
    to: &'a LocalPath,
    under: Under<'a>,
    /// Whether the new file is on a server and can be deleted through its handle.
    is_remote: bool,
    /// Our own handle to the new file. It outlives the copy: only when Windows has returned is it known whether the file
    /// may stay. On a server the file also gets its name through it, see [`take_name`].
    kept: Option<OwnedHandle>,
    /// The new file while it is doomed. Its handle is open for as long as Windows copies.
    doomed: Option<HANDLE>,
    /// Whether it stays doomed in `kept` when Windows has finished, see [`Under::PartialHeld`].
    held: bool,
    /// Whether the content is complete.
    ended: bool,
    /// Whether less than a whole stream has arrived.
    short: bool,
    failed: Option<Failed>,
    stopped: bool,
}

impl Callback<'_> {
    /// The new file is there, and empty. `more` than its content will be copied: other streams.
    fn begin(&mut self, file: HANDLE, more: bool) -> Result<(), Failed> {
        // SAFETY: Windows has this handle open during the call.
        let own = unsafe { BorrowedHandle::borrow_raw(file.0) }.try_clone_to_owned();
        self.kept = Some(own.map_err(|e| Failed::With(e.into()))?);
        // Not asked about the small ones, of which there are thousands.
        if self.under != Under::OwnName {
            self.is_remote = is_remote(file);
        }
        if self.under != Under::OwnName && !self.is_remote {
            // Other streams can't be opened while it is doomed.
            if matches!(self.under, Under::PartialHeld(..)) && !more && doom(file).is_ok() {
                self.held = true;
                return Ok(());
            }
            if open(self.to, DELETE.0, FILE_FLAG_OPEN_REPARSE_POINT)
                .is_err_and(|e| e.kind() == ErrorKind::AccessDenied)
            {
                return Err(Failed::NotThisWay);
            }
        }
        self.doomed = doom(file).is_ok().then_some(file);
        if self.doomed.is_none() && self.under == Under::OwnName {
            return Err(Failed::NotThisWay);
        }
        self.is_remote &= self.doomed.is_some();
        Ok(())
    }

    /// Another stream is open. The file is doomed again, which it can't be while one is opened.
    fn begin_another(&mut self) -> Result<(), Failed> {
        if let (true, Some(kept)) = (self.is_remote, &self.kept) {
            let file = HANDLE(kept.as_raw_handle());
            self.doomed = doom(file).is_ok().then_some(file);
        }
        Ok(())
    }

    /// A stream is complete, and the first one is the content. What comes now are other streams, dates and attributes.
    ///
    /// Windows also says this when it was told to stop, and just before it says that it could not read or write the rest.
    /// So the file is only spared for now, and doomed again when `CopyFile2` returns an error.
    fn end(&mut self) -> Result<(), Failed> {
        if self.stopped {
            return Ok(());
        }
        self.ended = true;
        let file = self.doomed.take();
        file.map_or(Ok(()), spare).map_err(Failed::With)
    }

    fn go_on_if(
        &mut self,
        done: impl FnOnce(&mut Self) -> Result<(), Failed>,
    ) -> COPYFILE2_MESSAGE_ACTION {
        match done(self) {
            Ok(()) => COPYFILE2_PROGRESS_CONTINUE,
            Err(failed) => {
                self.failed = Some(failed);
                self.stopped = true;
                COPYFILE2_PROGRESS_CANCEL
            }
        }
    }
}

/// Also for the smallest files: reading and writing them ourselves took four times as long in the VM (5,000 files on
/// eight threads, 5.0 s against 1.2 s), with streams, dates and attributes still to do.
fn copy_file_2(
    from: &LocalPath,
    what: Source,
    to: &LocalPath,
    flags: COPYFILE_FLAGS,
    under: Under<'_>,
    step: OnProgress<'_>,
) -> Result<Copied, Failed> {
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
            COPYFILE2_CALLBACK_STREAM_STARTED => {
                // SAFETY: the type says which member of the union is set.
                let started = unsafe { message.Info.StreamStarted };
                // The first stream is the content. The others can only be opened when the file is there to stay.
                if started.dwStreamNumber != 1 {
                    return callback.go_on_if(Callback::begin_another);
                }
                let (all, own) = (started.uliTotalFileSize, started.uliStreamSize);
                return callback.go_on_if(|this| this.begin(started.hDestinationFile, all != own));
            }
            COPYFILE2_CALLBACK_STREAM_FINISHED => {
                // SAFETY: as above.
                let ended = unsafe { message.Info.StreamFinished };
                callback.short |= ended.uliStreamBytesTransferred < ended.uliStreamSize;
                return callback.go_on_if(Callback::end);
            }
            COPYFILE2_CALLBACK_ERROR => {
                callback.stopped = true;
                return COPYFILE2_PROGRESS_CONTINUE;
            }
            // SAFETY: as above.
            COPYFILE2_CALLBACK_CHUNK_FINISHED => unsafe {
                message.Info.ChunkFinished.uliTotalBytesTransferred
            },
            _ => return COPYFILE2_PROGRESS_CONTINUE,
        };
        match catch_unwind(AssertUnwindSafe(|| (callback.step)(done))) {
            Ok(ControlFlow::Continue(())) => return COPYFILE2_PROGRESS_CONTINUE,
            Ok(ControlFlow::Break(())) => {}
            Err(panic) => callback.panic = Some(panic),
        }
        callback.stopped = true;
        COPYFILE2_PROGRESS_CANCEL // deletes the file
    }
    let mut callback = Callback {
        step,
        panic: None,
        to,
        under,
        is_remote: false,
        kept: None,
        doomed: None,
        held: false,
        ended: false,
        short: false,
        failed: None,
        stopped: false,
    };
    let (source, target) = (from, to);
    let (from, to) = (from.to_win32(), to.to_win32());
    let context = &raw mut callback;
    let copy = |flags| {
        let options = COPYFILE2_EXTENDED_PARAMETERS {
            dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
            dwCopyFlags: flags,
            pfCancel: std::ptr::null_mut(),
            pProgressRoutine: Some(told),
            pvCallbackContext: context.cast(),
        };
        // SAFETY: both paths end with a zero. The options and what they point to live until the call returns.
        unsafe { CopyFile2(pcwstr(&from), pcwstr(&to), Some(&options)) }
    };
    let mut result = copy(flags);
    // The flags that only make it quicker are younger than Windows 10.
    let extra = COPY_FILE_REQUEST_COMPRESSED_TRAFFIC | COPY_FILE_ENABLE_SPARSE_COPY;
    if let Err(e) = &result
        && WIN32_ERROR::from_error(e) == Some(ERROR_INVALID_PARAMETER)
        && flags.0 & extra.0 != 0
    {
        result = copy(COPYFILE_FLAGS(flags.0 & !extra.0));
    }
    let mut result = result.map_err(error);
    // Somebody made the source shorter meanwhile. Windows calls that a success, and the rest of the new file is zeros. A
    // server that copies by itself calls it "access denied". A disk that merely counts differently has a source that is
    // as it was.
    let may_be_cut = match &result {
        Ok(()) => true,
        Err(e) => e.kind() == ErrorKind::AccessDenied,
    };
    if callback.short && may_be_cut && !Source::ask(source).is_ok_and(|now| now.is_as(&what)) {
        result = Err(Error::from_windows(ERROR_SHARING_VIOLATION.0));
    }
    let mut kept = callback.kept.take();
    if let Err(e) = &result
        && let Some(file) = kept.take()
    {
        let is_doomed = doom(HANDLE(file.as_raw_handle())); // nobody may be able to when it is closed
        drop(file);
        // A disk that can't do it like this. Nobody else has a file with a name of this kind.
        let is_ours = under != Under::OwnName && callback.failed.is_none();
        if is_doomed.is_err() && is_ours && e.kind() != ErrorKind::Offline {
            let _ = delete(target, true);
        }
    }
    if let Some(panic) = callback.panic {
        resume_unwind(panic);
    }
    if let Some(failed) = callback.failed {
        return Err(failed);
    }
    if let Err(e) = &result
        && callback.ended
        && e.kind() == ErrorKind::AccessDenied
        && callback.held
        && let Under::PartialHeld(name, replace) = under
    {
        // Another stream that is empty, so that the sizes didn't tell, and it can't be opened in a doomed file. That is
        // gone by now, and the next one takes the longer way.
        let under = Under::Partial(name, replace);
        return copy_file_2(source, what, target, flags, under, callback.step);
    }
    let result = match result {
        // It would be gone by now.
        Ok(()) if callback.doomed.is_some() => Err(Error::other("Windows didn't finish the copy")),
        result => result,
    };
    if result
        .as_ref()
        .is_err_and(|e| e.kind() == ErrorKind::AccessDenied)
    {
        // SAFETY: the text ends with a zero and lives until the call returns.
        let there = unsafe { GetFileAttributesW(pcwstr(&to)) };
        let unreadable = there == INVALID_FILE_ATTRIBUTES
            && error(windows::core::Error::from_thread()).kind() == ErrorKind::AccessDenied;
        // Windows calls it "access denied" when the name belongs to a folder, not "exists" as for files.
        if there != INVALID_FILE_ATTRIBUTES && there & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return Err(Failed::With(Error::new(ErrorKind::AlreadyExists)));
        }
        // A file that is about to go, such as the one another Bex is just writing here. No administrator can help.
        if unreadable && may_create_in(target) {
            return Err(Failed::With(Error::from_windows(ERROR_SHARING_VIOLATION.0)));
        }
    }
    result.map_err(Failed::With)?;
    if callback.held {
        return Ok(Copied::Partial(kept));
    }
    let kept = kept.filter(|_| callback.is_remote);
    let (Under::Partial(name, replace) | Under::PartialHeld(name, replace), Some(kept)) =
        (under, kept)
    else {
        return Ok(Copied::Partial(None));
    };
    let file = HANDLE(kept.as_raw_handle());
    match take_name(file, name, false) {
        Ok(true) => Ok(Copied::Named),
        Ok(false) => Ok(Copied::Partial(None)),
        // By path, as everywhere else.
        Err(e) if replace && e.kind() == ErrorKind::AlreadyExists => Ok(Copied::Partial(None)),
        Err(e) => {
            let _ = doom(file);
            Err(match e.kind() {
                ErrorKind::AccessDenied => Failed::NotThisWay,
                _ => Failed::With(e),
            })
        }
    }
}

/// Moves within a volume. Tells "no permission" from "in use", for which Windows has one code here. Bex's own previews
/// are never the reason that it is in use.
pub fn rename(from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
    let Err(refused) = move_file(from, to, replace) else {
        return Ok(());
    };
    let refused = match refused.kind() {
        ErrorKind::AccessDenied if !replace && is_taken(from, to) => {
            return Err(Error::from_windows(ERROR_ALREADY_EXISTS.0));
        }
        ErrorKind::AccessDenied => why_refused(why_not_moved(from, to, replace, refused), from, to),
        _ => refused,
    };
    if refused.kind() != ErrorKind::InUse {
        return Err(refused);
    }
    give_way(|was_open| {
        let step = || match move_file(from, to, replace) {
            // Somebody else has it open and shares it, such as the indexer or another Bex.
            Err(_) if replace => replace_open(from, to),
            done => done,
        };
        // A connection to a server closes a file a moment after we did.
        let waits: &[u64] = if was_open { &[20, 100] } else { &[] };
        waits
            .iter()
            .fold(step(), |done, wait| {
                done.or_else(|_| {
                    std::thread::sleep(Duration::from_millis(*wait));
                    step()
                })
            })
            .map_err(|_| refused)
    })
}

fn move_file(from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
    let (old, new) = (from.to_win32(), to.to_win32());
    let flags = if replace {
        MOVEFILE_REPLACE_EXISTING
    } else {
        MOVE_FILE_FLAGS(0)
    };
    // SAFETY: both texts end with a zero and live until the call returns.
    unsafe { MoveFileExW(pcwstr(&old), pcwstr(&new), flags) }.map_err(error)
}

/// Whether there is something at `to` already. A server answers "access denied", and not that, when somebody has open
/// what is there.
pub fn is_taken(from: &LocalPath, to: &LocalPath) -> bool {
    !from.is_same(to) && open(to, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT).is_ok()
}

/// The reason for an "access denied" of [`move_file`].
fn why_not_moved(from: &LocalPath, to: &LocalPath, replace: bool, refused: Error) -> Error {
    let source = match open(
        from,
        DELETE.0 | FILE_READ_ATTRIBUTES.0,
        FILE_FLAG_OPEN_REPARSE_POINT,
    ) {
        Ok(source) => source,
        Err(e) if e.kind() == ErrorKind::InUse => return e,
        Err(_) => return refused,
    };
    let Ok((about, _)) = attributes(&source) else {
        return refused;
    };
    // A folder with an open file in it can't be moved, although the person may.
    let is_folder = about & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    if !is_folder && replace {
        if let Err(e) = can_replace(to) {
            return e;
        }
    } else if !is_folder {
        return refused;
    }
    // The person may take it from there, may put something here, and may delete what is here. What is left is that
    // somebody has it open, or that it is a program that runs.
    match may_create_in(to) {
        true => Error::from_windows(ERROR_SHARING_VIOLATION.0),
        false => refused,
    }
}

/// Replaces a file that somebody has open but shares: they keep the old one, which has no name any more. Only NTFS and
/// ReFS on this PC can do it, from Windows 10 1709 on. Everybody else says so and does nothing.
fn replace_open(from: &LocalPath, to: &LocalPath) -> Result<()> {
    let file = open(
        from,
        DELETE.0 | SYNCHRONIZE.0 | FILE_READ_ATTRIBUTES.0,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    rename_open(
        HANDLE(file.as_raw_handle()),
        to,
        FileRenameInfoEx,
        FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS,
    )
}

/// `class` is `FileRenameInfo` or `FileRenameInfoEx`. The first one takes no other flag than the one for replacing.
fn rename_open(
    file: HANDLE,
    to: &LocalPath,
    class: FILE_INFO_BY_HANDLE_CLASS,
    flags: u32,
) -> Result<()> {
    let name = to.to_win32();
    let units = name.strip_suffix(&[0]).unwrap_or(&name);
    // The structure has room for one unit, and Windows wants a zero after the last one too.
    let size = size_of::<FILE_RENAME_INFO>() + units.len() * 2;
    let mut room = vec![0u64; size.div_ceil(8)];
    let info = room.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `room` is zeroed, aligned to 8 bytes and long enough for the structure with the whole name.
    unsafe {
        (&raw mut (*info).Anonymous.Flags).write(flags);
        (&raw mut (*info).FileNameLength).write(units.len() as u32 * 2);
        (&raw mut (*info).FileName)
            .cast::<u16>()
            .copy_from_nonoverlapping(units.as_ptr(), units.len());
    }
    // SAFETY: Windows only reads, and is told how much there is.
    unsafe { SetFileInformationByHandle(file, class, info.cast(), size as u32) }.map_err(error)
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
    set_raw(HANDLE(file.as_raw_handle()), class, info)
}

fn set_raw<T>(file: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> Result<()> {
    // SAFETY: Windows only reads, and is told how much there is. A wrong structure would give an error or a wrong
    // setting, but touches no other memory. A handle that is closed is refused.
    unsafe {
        SetFileInformationByHandle(
            file,
            class,
            (info as *const T).cast(),
            size_of::<T>() as u32,
        )
    }
    .map_err(error)
}

/// Deletes a file, a link or an empty folder, by handle: one way for all three, and links are never followed. When it
/// says that it is done, the name is gone. Bex's own previews are never the reason that it isn't.
///
/// When it says that a file is in use, the file is as it was, and stays when whoever has it open closes it.
pub fn delete(path: &LocalPath, also_read_only: bool) -> Result<()> {
    if path.is_root() {
        return Err(Error::unsupported());
    }
    see_it_gone(path, |alone| {
        let file = open_to_delete(path, alone)?;
        delete_open(&file, path, also_read_only, alone)
    })
}

/// What Windows means by "deleted".
pub enum Marked {
    /// The name goes with the handle that deleted it.
    Gone,
    /// It goes when nobody has it open any more. Until then it is in every listing, and nobody can open it.
    WhenClosed,
    /// Nothing has happened: here a mark waits for the last who has the file open, and nobody can take it back. So it
    /// has to be opened again in a way that shows that nobody has.
    NotAlone,
}

/// Runs `mark`, which marks what is at `path` as deleted, until that has worked and the name is gone. `mark` is told
/// whether it has to have the file for itself: see [`open_to_delete`].
///
/// If it is refused, previews of ours close their files. On a server, anybody else gets a moment too: a scanner or the
/// listing of another program needs no more, and operations try again a few times.
fn see_it_gone(path: &LocalPath, mut mark: impl FnMut(bool) -> Result<Marked>) -> Result<()> {
    let on_server = places::drive_kind(&path.root()) == DriveKind::Network;
    let mut step = || {
        let marked = mark(on_server)?;
        match marked {
            Marked::NotAlone => mark(true),
            marked => Ok(marked),
        }
    };
    let is_refused = |done: &Result<Marked>| {
        done.as_ref().is_err_and(|e| {
            matches!(e.kind(), ErrorKind::AccessDenied | ErrorKind::InUse) && e.reason().is_none()
        })
    };
    let mut done = step();
    if is_refused(&done) && is_going(path) {
        done = Ok(Marked::WhenClosed);
    }
    if is_refused(&done) {
        let in_use = done.as_ref().is_err_and(|e| e.kind() == ErrorKind::InUse);
        let (ours, others): (&[u64], &[u64]) = match on_server && in_use {
            // A connection to a server closes a file a moment after we did.
            true => (&[0, 20, 100], &[20, 80, 200]),
            false => (&[0], &[]),
        };
        let mut again = |waits: &[u64]| {
            for wait in waits {
                std::thread::sleep(Duration::from_millis(*wait));
                let next = step();
                if !is_refused(&next) {
                    done = next;
                    return true;
                }
            }
            false
        };
        if !give_way(|was_open| was_open && again(ours)) {
            again(others);
        }
    }
    match done {
        Ok(Marked::Gone) => Ok(()),
        // Somebody else has marked it, or this try is the second one.
        Err(e) if e.reason() == Some(Reason::BeingDeleted) => until_gone(path),
        Ok(_) => until_gone(path),
        Err(e) => Err(e),
    }
}

/// Opens a file, a link or a folder to delete it.
///
/// `alone` is for where a mark can't be taken back and waits for the last who has the file open: on servers and on FAT.
/// Then this fails with `InUse` if anybody has it open, also if they share it for deleting. Without that, the file would
/// go when they close it, whatever the person has answered by then.
///
/// Folders are never refused like that. Everybody who looks at one has it open, and closes it when it is deleted. And
/// only empty ones are deleted, so nothing is lost with one.
fn open_to_delete(path: &LocalPath, alone: bool) -> Result<OwnedHandle> {
    let access = DELETE.0 | FILE_READ_ATTRIBUTES.0;
    let shared = || open(path, access, FILE_FLAG_OPEN_REPARSE_POINT);
    if !alone {
        return shared();
    }
    let nobody = FILE_SHARE_MODE(0);
    match open_sharing(path, access, FILE_FLAG_OPEN_REPARSE_POINT, nobody) {
        Err(e) if e.kind() == ErrorKind::InUse => match is_folder(path) {
            true => shared(),
            false => Err(e),
        },
        Err(e)
            if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::Offline)
                || e.reason() == Some(Reason::BeingDeleted) =>
        {
            Err(e)
        }
        // Nothing may become impossible to delete because a server doesn't know this.
        Err(_) => shared(),
        file => file,
    }
}

/// A link to a folder counts as one.
fn is_folder(path: &LocalPath) -> bool {
    open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)
        .and_then(|file| attributes(&file))
        .is_ok_and(|(about, _)| about & FILE_ATTRIBUTE_DIRECTORY.0 != 0)
}

/// Marks the original of a move as deleted if the copy is complete.
fn mark_original(
    path: &LocalPath,
    known: &Entry,
    copy: &LocalPath,
    job: &JobCtl,
    alone: bool,
) -> Result<Marked> {
    let mut file = open_to_delete(path, alone)?;
    // With the right to date it: a second handle would cost each file that goes to a server more round trips.
    let look = |access| open(copy, access, FILE_FLAG_OPEN_REPARSE_POINT);
    let copied = look(FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0)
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
    if same_file(&file, &copied)? {
        return Err(ErrorKind::AlreadyExists.into());
    }
    let (now, there) = (about(&file)?, about(&copied)?);
    let is_as_it_was = |file: &OwnedHandle| {
        about(file).is_ok_and(|e| (e.size, e.modified) == (now.size, now.modified))
    };
    // Reading takes a while, in which somebody can save the file.
    let is_copy = match is_copy_of(&there, &now, known) {
        Some(answer) => answer,
        // For itself is too much for this: nobody could read it, also not we.
        None if alone => {
            let itself = old_id(&file);
            drop(file);
            let same = have_same_content(path, copy, job)?;
            file = open_to_delete(path, alone)?;
            same && old_id(&file) == itself && is_as_it_was(&file)
        }
        None => have_same_content(path, copy, job)? && is_as_it_was(&file),
    };
    if !is_copy {
        return Err(ErrorKind::Changed.into());
    }
    if now.created.is_known() && now.created != there.created {
        // 0 leaves the other values as they are.
        let created = FILE_BASIC_INFO {
            CreationTime: now.created.filetime().max(0),
            ..Default::default()
        };
        if let Err(e) = set(&copied, FileBasicInfo, &created) {
            log::debug!("a moved file is new from today: {e}"); // no reason to keep both
        }
    }
    // By the same handle, so there is no moment in between.
    delete_open(&file, path, true, alone)
}

/// Whether it is deleted already and only waits for somebody who has it open. Windows says "access denied" to everybody
/// who asks for it, and only its inner code tells that from a missing permission. Nothing else may: a colleague's
/// protected file must never be said to be deleted.
fn is_going(path: &LocalPath) -> bool {
    open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)
        .is_err_and(|e| e.reason() == Some(Reason::BeingDeleted))
}

/// "Access denied", with the item that caused it if one of these is being deleted. No administrator can help then.
pub fn why_refused(refused: Error, from: &LocalPath, to: &LocalPath) -> Error {
    if refused.kind() != ErrorKind::AccessDenied
        || !matches!(refused.reason(), None | Some(Reason::BeingDeleted))
    {
        return refused;
    }
    match [from, to].into_iter().find(|path| is_going(path)) {
        Some(path) => being_deleted(path),
        None => refused,
    }
}

fn being_deleted(path: &LocalPath) -> Error {
    Error::from_windows(ERROR_ACCESS_DENIED.0)
        .with_reason(Reason::BeingDeleted)
        .at(&Location::Local(path.clone()))
}

/// Sees to it that something is gone that was deleted where that waits for the last who has it open. If that is a
/// preview of ours, it closes the file. Anybody else gets a moment. After that nobody can use it any more, but it is
/// there, and that is what the person has to hear.
fn until_gone(path: &LocalPath) -> Result<()> {
    // Why it isn't gone yet. Without the inner code, "access denied" is what it says.
    let still = || match open(path, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT) {
        Err(e) if e.kind() == ErrorKind::AccessDenied && e.reason().is_none() => Some(e),
        Err(e) if !matches!(e.kind(), ErrorKind::AccessDenied | ErrorKind::InUse) => None,
        _ => Some(being_deleted(path)),
    };
    let mut why = still();
    if why.is_some() {
        let mut goes_within = |waits: &[u64]| {
            waits.iter().any(|wait| {
                std::thread::sleep(Duration::from_millis(*wait));
                why = still();
                why.is_none()
            })
        };
        // A connection to a server closes a file a moment after we did.
        if !give_way(|was_open| was_open && goes_within(&[0, 20, 100])) {
            goes_within(&[20, 80, 200]);
        }
    }
    why.map_or(Ok(()), Err)
}

/// Marks what is open as deleted. `path` is where it is, and `alone` how [`open_to_delete`] has opened it. The caller
/// closes it, and then sees to what is left to do.
pub fn delete_open(
    file: &OwnedHandle,
    path: &LocalPath,
    also_read_only: bool,
    alone: bool,
) -> Result<Marked> {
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
        // No server is known to do this. One that says so and only means the other way is not believed.
        Ok(()) if places::drive_kind(&path.root()) == DriveKind::Network => {
            return Ok(Marked::WhenClosed);
        }
        Ok(()) => return Ok(Marked::Gone),
        // FAT, and servers that don't know the call.
        Err(e) if matches!(e.code(), Some(1 | 50 | 87 | 124)) => {
            let about = attributes(file)?.0;
            if !alone && about & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
                return Ok(Marked::NotAlone);
            }
            let read_only = about & FILE_ATTRIBUTE_READONLY.0 != 0;
            if read_only && also_read_only {
                set_read_only(path, false)?;
            }
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            match set(file, FileDispositionInfo, &info) {
                Ok(()) => return Ok(Marked::WhenClosed),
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
    /// It disappears when it is closed, see [`doom`].
    doomed: bool,
    partial: LocalPath,
    to: LocalPath,
    replace: bool,
    modified: Option<Time>,
    note: Option<Note>,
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
        let modified = options.modified.unwrap_or(Time::UNKNOWN);
        let note = Note::partial(&partial, options.size_hint.unwrap_or(0), modified);
        let file = File::options()
            .access_mode(GENERIC_WRITE.0 | DELETE.0)
            .create_new(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(partial.to_path_buf())?;
        let sink = Self {
            doomed: doom(HANDLE(file.as_raw_handle())).is_ok(),
            file: Some(file),
            partial,
            to: to.clone(),
            replace: options.replace,
            modified: options.modified,
            note: Some(note),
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
        let about = self.file()?.metadata()?;
        if let Some(note) = &self.note {
            note.complete(&self.partial, about.len(), Time::from(about.modified()?));
        }
        let file = self
            .file
            .take()
            .ok_or_else(|| io::Error::other("the file is closed"))?;
        let file = OwnedHandle::from(file);
        if self.doomed {
            spare(HANDLE(file.as_raw_handle()))?;
            self.doomed = false;
        }
        give_name(file, &self.partial, &self.to, self.replace)?;
        self.note = None;
        drop_left_behind(&self.to);
        self.partial = self.to.clone(); // nothing left to clean up
        Ok(())
    }
}

impl Drop for FileSink {
    fn drop(&mut self) {
        self.file = None;
        if self.partial != self.to
            && !self.doomed
            && let Some(note) = self.note.take()
        {
            drop_partial(&self.partial, note);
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

    fn original(path: &LocalPath, known: &Entry, copy: &LocalPath) -> Result<()> {
        WindowsFileOps.delete_original(path, known, copy, &JobCtl::new())
    }

    fn set_date(path: &LocalPath, seconds: i64) {
        let time = Time::from_unix(seconds, 0).to_system_time().unwrap();
        let file = File::options().write(true).open(path.to_path_buf());
        file.unwrap().set_modified(time).unwrap();
    }

    /// The names in a folder, without what [`Temp`] is not asked about.
    fn names(t: &Temp) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(t.0.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_of_the_same_size_is_not_enough() {
        let t = Temp::new();
        let (from, to) = (t.file("a.txt", "one"), t.file("b.txt", "two"));
        set_date(&from, 1_000_000_000);
        let known = entry(&from);
        for date in [1_000_000_003, 2_000_000_000] {
            set_date(&to, date);
            let refused = original(&from, &known, &to).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Changed);
        }
        // A server that doesn't keep dates.
        fs::write(to.to_path_buf(), "one").unwrap();
        original(&from, &known, &to).unwrap();
        assert_eq!(names(&t), ["b.txt"]);
        // FAT32: every other second.
        let from = t.file("a.txt", "one");
        set_date(&from, 1_000_000_001);
        set_date(&to, 1_000_000_002);
        original(&from, &entry(&from), &to).unwrap();
        assert_eq!(names(&t), ["b.txt"]);
    }

    #[test]
    fn long_names_that_differ_at_the_end_dont_mix() {
        let t = Temp::new();
        for folder in ["in", "out"] {
            fs::create_dir(t.at(folder).to_path_buf()).unwrap();
        }
        let long = "n".repeat(240);
        let at = |folder: &str, i: usize| {
            t.at(folder)
                .join(format!("{long}{i:04}.txt").as_str())
                .unwrap()
        };
        // Larger than what is copied in one go, so that they overlap.
        let content = |i: usize| vec![i as u8; (1 << 20) + i];
        let small = |i: usize| vec![i as u8; 1000 + i];
        let count = 48;
        for i in 0..count {
            let content = if i % 2 == 0 { content(i) } else { small(i) };
            fs::write(at("in", i).to_path_buf(), content).unwrap();
        }
        for round in 0..2 {
            std::thread::scope(|scope| {
                for thread in 0..8 {
                    scope.spawn(move || {
                        for i in (thread..count).step_by(8) {
                            copy_of(&at("in", i), &at("out", i), round > 0).unwrap();
                        }
                    });
                }
            });
            for i in 0..count {
                let same = fs::read(at("in", i).to_path_buf()).unwrap()
                    == fs::read(at("out", i).to_path_buf()).unwrap();
                assert!(same, "round {round}, file {i}");
            }
            let there = fs::read_dir(t.at("out").to_path_buf()).unwrap().count();
            assert_eq!(there, count, "nothing else is left");
        }
    }

    /// Everything that a file can have, small and large, new and in place of another.
    #[test]
    fn a_copy_has_everything() {
        let t = Temp::new();
        for (size, read_only, stream) in [
            (0, false, false),
            (0, true, true),
            (1000, true, true),
            (5 << 20, true, true),
            (5 << 20, false, false),
        ] {
            let from = t.at("a.txt");
            fs::write(from.to_path_buf(), vec![7; size]).unwrap();
            let named = |at: &LocalPath| format!("{}:extra", at.to_path_buf().display());
            if stream {
                fs::write(named(&from), "more").unwrap();
            }
            set_date(&from, 1_000_000_000);
            set_read_only(&from, read_only).unwrap();
            assert_eq!(WindowsFileOps.has_streams(&from), Ok(stream));
            for replace in [false, true] {
                let to = t.at("b.txt");
                if replace {
                    fs::write(to.to_path_buf(), "old").unwrap();
                }
                copy_of(&from, &to, replace).unwrap();
                let (a, b) = (entry(&from), entry(&to));
                assert_eq!((b.size, b.modified), (a.size, a.modified));
                assert_eq!(b.attrs.contains(Attrs::READ_ONLY), read_only);
                let content = fs::read(to.to_path_buf()).unwrap();
                assert!(content.len() == size && content.iter().all(|&b| b == 7));
                assert_eq!(fs::read(named(&to)).is_ok_and(|s| s == b"more"), stream);
                assert_eq!(names(&t), ["a.txt", "b.txt"]);
                delete(&to, true).unwrap();
            }
            delete(&from, true).unwrap();
        }
    }

    /// The new file is held open to its last step, in which other streams can't be opened.
    #[test]
    fn replacing_keeps_streams_date_and_attributes() {
        let t = Temp::new();
        for (name, stream) in [("none", None), ("some", Some("x")), ("empty", Some(""))] {
            let (from, to) = (
                t.file(name, "new"),
                t.file(&format!("{name} to"), "old one"),
            );
            if let Some(content) = stream {
                fs::write(format!("{}:more", from.to_path_buf().display()), content).unwrap();
            }
            set_date(&from, 1_000_000_000);
            set_read_only(&from, true).unwrap();
            copy_of(&from, &to, true).unwrap();
            assert_eq!(text(&to).as_deref(), Some("new"));
            let (one, other) = (entry(&from), entry(&to));
            assert_eq!(
                (one.modified, one.attrs),
                (other.modified, other.attrs),
                "{name}"
            );
            if let Some(content) = stream {
                let more = format!("{}:more", to.to_path_buf().display());
                assert_eq!(fs::read_to_string(more).unwrap(), content);
            }
            // Now it is read-only, and stays.
            assert!(copy_of(&from, &to, true).is_err());
        }
        assert_eq!(names(&t).len(), 6, "no partial file: {:?}", names(&t));
        for name in names(&t) {
            set_read_only(&t.at(&name), false).unwrap();
        }
    }

    /// Somebody reads the old file and lets others delete it.
    #[test]
    fn a_file_that_is_read_can_be_replaced_as_before() {
        let t = Temp::new();
        let (from, to) = (t.file("a", "new"), t.file("b", "old"));
        let reader = File::open(to.to_path_buf()).unwrap();
        let replaced = copy_of(&from, &to, true);
        drop(reader);
        assert_eq!(names(&t), ["a", "b"]);
        let now = text(&to);
        assert_eq!(
            now.as_deref(),
            Some(if replaced.is_ok() { "new" } else { "old" })
        );
    }

    /// While it is copied nobody can open it, and cancelling leaves nothing.
    #[test]
    fn half_a_file_is_never_there() {
        let t = Temp::new();
        let from = t.at("a.bin");
        fs::write(from.to_path_buf(), vec![7; 3 << 20]).unwrap();
        for size in [3 << 20, 1000] {
            File::options()
                .write(true)
                .open(from.to_path_buf())
                .unwrap()
                .set_len(size)
                .unwrap();
            let to = t.at("b.bin");
            let mut seen = 0;
            let copied = WindowsFileOps.copy(&from, &to, false, &JobCtl::new(), &mut |_| {
                seen += 1;
                assert!(fs::read(to.to_path_buf()).is_err(), "not under its name");
                for name in names(&t) {
                    let is_ours = name.ends_with(crate::PARTIAL_SUFFIX) || name == "b.bin";
                    assert!(!is_ours || fs::read(t.at(&name).to_path_buf()).is_err());
                }
                ControlFlow::Break(())
            });
            assert!(copied.unwrap_err().is_cancelled() && seen == 1);
            assert_eq!(names(&t), ["a.bin"]);
        }
    }

    /// A folder for handing something in: one may add files, and not touch them again.
    #[test]
    fn a_folder_that_only_takes() {
        let t = Temp::new();
        only_takes(&t, &t.at(""), ONLY_TAKES);
        let t = Temp::new();
        only_takes(&t, &t.at(""), BARELY_TAKES);
    }

    /// The same through a share, where Windows' answers differ. Only an administrator gets to this one.
    #[test]
    fn a_folder_on_a_share_that_only_takes() {
        for rights in [ONLY_TAKES, BARELY_TAKES] {
            let t = Temp::new();
            if let Some(there) = on_share(&t) {
                only_takes(&t, &there, rights);
            }
        }
    }

    /// For the folder and what is in it, and for files only.
    const ONLY_TAKES: [&str; 2] = ["(OI)(CI)(RX,WD,AD,WEA,WA)", "(OI)(IO)(RX)"];
    /// The least with which something can be put into a folder. Not even the handle that made a file may rename it.
    const BARELY_TAKES: [&str; 2] = ["(CI)(X,WD,AD)", "(OI)(IO)(W)"];

    /// `there` is another path of `t`.
    fn only_takes(t: &Temp, there: &LocalPath, rights: [&str; 2]) {
        const SIZE: usize = 3 << 20;
        let from = t.at("a.bin");
        fs::write(from.to_path_buf(), vec![7; SIZE]).unwrap();
        // A server takes no other streams with so few rights, whoever copies.
        let has_streams = rights == ONLY_TAKES;
        if has_streams {
            fs::write(t.at("a.bin:more").to_path_buf(), vec![8; SIZE]).unwrap();
        }
        let folder = t.at("box");
        fs::create_dir(folder.to_path_buf()).unwrap();
        let user = std::env::var("USERNAME").unwrap();
        let icacls = |args: &[&str]| {
            let done = std::process::Command::new("icacls")
                .arg(folder.to_path_buf())
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        let [all, files] = rights.map(|rights| format!("{user}:{rights}"));
        icacls(&["/inheritance:r", "/grant", &all, "/grant", &files]);
        let into = |name: &str| there.join("box").unwrap().join(name).unwrap();
        let there_now = || -> Vec<_> {
            if rights == BARELY_TAKES {
                icacls(&["/grant", &format!("{user}:(RX)")]);
            }
            let mut names: Vec<_> = fs::read_dir(folder.to_path_buf())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            if rights == BARELY_TAKES {
                icacls(&["/grant:r", &all, "/grant", &files]);
            }
            names
        };
        let copied = copy_of(&from, &into("b.bin"), false);
        let again = copy_of(&from, &into("b.bin"), false);
        let replaced = copy_of(&from, &into("b.bin"), true);
        // What was to be replaced can be gone by the time it is.
        let new = copy_of(&from, &into("c.bin"), true);
        let after_copies = there_now();
        // Stopped within the content, and after it.
        let stopped =
            [SIZE as u64 / 2, SIZE as u64 + u64::from(has_streams)].map(|at| {
                WindowsFileOps.copy(&from, &into("d.bin"), false, &JobCtl::new(), &mut |done| {
                    match done >= at {
                        true => ControlFlow::Break(()),
                        false => ControlFlow::Continue(()),
                    }
                })
            });
        let after_stops = there_now();
        let write = |name: &str, commits: bool| -> Result<()> {
            let mut sink = Box::new(FileSink::create(&into(name), &WriteOpts::default())?);
            sink.write_all(&vec![9; SIZE])?;
            match commits {
                true => sink.commit(),
                false => Ok(()),
            }
        };
        let written = [write("e.bin", true), write("f.bin", false)];
        let at_the_end = there_now();
        icacls(&["/reset", "/T"]);
        let streams = [r"box\b.bin", r"box\b.bin:more"]
            .map(|name| fs::read(t.at(name).to_path_buf()).map(|content| content.len()));

        copied.unwrap();
        assert_eq!(again.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(replaced.unwrap_err().kind(), ErrorKind::AccessDenied);
        new.unwrap();
        assert_eq!(after_copies, ["b.bin", "c.bin"]);
        assert!(
            stopped
                .iter()
                .all(|s| s.as_ref().unwrap_err().is_cancelled())
        );
        assert_eq!(after_stops, ["b.bin", "c.bin"]);
        let [written, dropped] = written;
        dropped.unwrap();
        match written {
            Ok(()) => assert_eq!(at_the_end, ["b.bin", "c.bin", "e.bin"]),
            Err(e) => {
                assert_eq!((rights, e.kind()), (BARELY_TAKES, ErrorKind::AccessDenied));
                assert_eq!(at_the_end, ["b.bin", "c.bin"]);
            }
        }
        let [content, more] = streams;
        assert_eq!(content.unwrap(), SIZE);
        assert_eq!(more.ok(), has_streams.then_some(SIZE));
    }

    /// Runs a tool of Windows, which has to work.
    fn tool(name: &str, args: &[&str]) {
        let done = std::process::Command::new(name).args(args).output();
        let done = done.unwrap();
        assert!(done.status.success(), "{name} {args:?}: {done:?}");
    }

    /// Another program has locked a part of the file, as mail stores and databases do. The folder is as it was before,
    /// and what was to be replaced is there.
    #[test]
    fn what_cannot_be_read_to_its_end_leaves_nothing() {
        let t = Temp::new();
        fs::create_dir(t.at("box").to_path_buf()).unwrap();
        for folder in [Some(t.at("")), on_share(&t)].into_iter().flatten() {
            let to = folder.join("box").unwrap().join("b.bin").unwrap();
            // The size, whether there is another stream, and whether that one is locked.
            for (size, more, locks_more) in [
                (600_000, false, false),
                (600_000, true, false),
                (600_000, true, true),
                (5 << 20, false, false),
                (5 << 20, true, false),
                (5 << 20, true, true),
            ] {
                let content: Vec<u8> = (0..size).map(|i| (i / 7) as u8).collect();
                let from = t.file("a.bin", "");
                fs::write(from.to_path_buf(), &content).unwrap();
                let stream = format!("{}:more", from.to_path_buf().display());
                if more {
                    fs::write(&stream, &content).unwrap();
                }
                let path = match locks_more {
                    true => stream.into(),
                    false => from.to_path_buf(),
                };
                let locks = hold_path(&path, ALL);
                let handle = HANDLE(locks.as_raw_handle());
                // SAFETY: the handle is open.
                unsafe { LockFile(handle, size as u32 / 2, 0, 1000, 0) }.unwrap();
                for replace in [false, true] {
                    let what = format!("{to} {size} {more} {locks_more} {replace}");
                    if replace {
                        t.file(r"box\b.bin", "old");
                    }
                    let copied = copy_of(&from, &to, replace);
                    let there: Vec<_> = fs::read_dir(t.at("box").to_path_buf())
                        .unwrap()
                        .map(|e| e.unwrap().file_name())
                        .collect();
                    assert_eq!(there.len(), usize::from(replace), "{what}: {there:?}");
                    let old = replace.then_some("old");
                    assert_eq!(text(&t.at(r"box\b.bin")).as_deref(), old, "{what}");
                    assert_eq!(copied.unwrap_err().kind(), ErrorKind::InUse, "{what}");
                }
                drop(locks);
                copy_of(&from, &to, true).unwrap();
                assert!(fs::read(to.to_path_buf()).unwrap() == content);
                delete(&to, true).unwrap();
                delete(&from, true).unwrap();
            }
        }
    }

    /// The opposite: a good copy that is taken for a bad one.
    #[test]
    fn every_kind_of_file_arrives_whole() {
        let t = Temp::new();
        let long = ["d", "e"].map(|name| name.repeat(130));
        fs::create_dir_all(t.at(&long.join(r"\")).to_path_buf()).unwrap();
        for folder in [Some(t.at("")), on_share(&t)].into_iter().flatten() {
            for kind in [
                "plain",
                "sparse",
                "compressed",
                "read-only",
                "stream",
                "long",
            ] {
                for size in [0, 1, (1 << 20) - 1, 1 << 20, 3 << 20] {
                    let from = t.file("a.bin", "");
                    let path = from.to_path_buf();
                    // The tools don't know long paths.
                    let name = path.display().to_string();
                    let name = name.trim_start_matches(r"\\?\").to_owned();
                    match kind {
                        "sparse" => tool("fsutil", &["sparse", "setflag", &name]),
                        "compressed" => tool("compact", &["/c", &name]),
                        "stream" => {
                            fs::write(format!("{name}:more"), vec![9; 2 * size + 5]).unwrap()
                        }
                        _ => {}
                    }
                    let mut content = vec![0; size];
                    // Holes and what can be compressed, and something at the end.
                    for at in (0..size / 3).chain(size.saturating_sub(9)..size) {
                        content[at] = (at / 3 % 251) as u8 + 1;
                    }
                    if kind == "sparse" {
                        let mut file = File::options().write(true).open(&path).unwrap();
                        file.write_all(&content[..size / 3]).unwrap();
                        let end = size.saturating_sub(9);
                        io::Seek::seek(&mut file, io::SeekFrom::Start(end as u64)).unwrap();
                        file.write_all(&content[end..]).unwrap();
                    } else {
                        fs::write(&path, &content).unwrap();
                    }
                    set_read_only(&from, kind == "read-only").unwrap();
                    let to = match kind {
                        "long" => long
                            .iter()
                            .fold(folder.clone(), |at, name| at.join(name.as_str()).unwrap())
                            .join("b.bin")
                            .unwrap(),
                        _ => folder.join("b.bin").unwrap(),
                    };
                    for replace in [false, true] {
                        let what = format!("{to} {kind} {size} {replace}");
                        if let Err(e) = copy_of(&from, &to, replace) {
                            panic!("{what}: {e}");
                        }
                        assert!(fs::read(to.to_path_buf()).unwrap() == content, "{what}");
                        let more = fs::metadata(format!("{}:more", to.to_path_buf().display()));
                        let expected = (kind == "stream").then_some(2 * size as u64 + 5);
                        assert_eq!(more.ok().map(|more| more.len()), expected, "{what}");
                        set_read_only(&to, false).unwrap();
                    }
                    delete(&to, true).unwrap();
                    delete(&from, true).unwrap();
                    assert_eq!(names(&t).len(), 1, "{:?}", names(&t));
                }
            }
        }
    }

    /// A log that is written meanwhile, and a file that is cut.
    #[test]
    fn a_file_that_changes_its_size_meanwhile() {
        let t = Temp::new();
        for folder in [Some(t.at("")), on_share(&t)].into_iter().flatten() {
            let to = folder.join("b.bin").unwrap();
            for (size, new_size) in [
                (600_000u64, 700_000u64),
                (600_000, 300_000),
                (600_000, 0),
                (24 << 20, 25 << 20),
                (24 << 20, 5 << 20),
                (24 << 20, 0),
            ] {
                for (from_folder, replace) in [(t.at(""), false), (folder.clone(), true)] {
                    let what = format!("{to} {size} {new_size} {replace}");
                    let content: Vec<u8> = (0..size).map(|i| (i / 7 % 251) as u8 + 1).collect();
                    let old = replace.then(|| text(&t.file("b.bin", "old"))).flatten();
                    t.file("a.bin", "");
                    let from = from_folder.join("a.bin").unwrap();
                    fs::write(from.to_path_buf(), &content).unwrap();
                    let mut other = File::options()
                        .write(true)
                        .share_mode(ALL.0)
                        .open(t.at("a.bin").to_path_buf())
                        .unwrap();
                    let mut change = true;
                    let known = Source::ask(&from).unwrap();
                    // For a small one the first message comes when everything is read. Listed before, and changed since.
                    if size < SMALL {
                        resize(&mut other, size, new_size);
                        change = false;
                    }
                    let copied = copy(&from, known, &to, replace, &mut |_| {
                        if std::mem::take(&mut change) {
                            resize(&mut other, size, new_size);
                        }
                        ControlFlow::Continue(())
                    });
                    let now = fs::read(t.at("b.bin").to_path_buf()).ok();
                    let source = fs::read(from.to_path_buf()).unwrap();
                    match copied {
                        Ok(()) => {
                            let now = now.unwrap();
                            let is_part = source.starts_with(&now) || now == content;
                            assert!(is_part, "{what}: {}", now.len());
                            assert!(now.len() as u64 >= size.min(new_size), "{what}");
                        }
                        Err(e) => {
                            assert!(new_size < size, "{what}: {e}");
                            assert_eq!(e.kind(), ErrorKind::InUse, "{what}");
                            assert_eq!(
                                now.as_deref(),
                                old.as_ref().map(|o| o.as_bytes()),
                                "{what}"
                            );
                            // The next attempt finds a file that is left alone.
                            copy_of(&from, &to, replace).unwrap();
                            assert!(fs::read(to.to_path_buf()).unwrap() == source);
                        }
                    }
                    assert_eq!(names(&t), ["a.bin", "b.bin"]);
                    delete(&t.at("b.bin"), true).unwrap();
                }
            }
        }
    }

    fn resize(file: &mut File, size: u64, new_size: u64) {
        match new_size.checked_sub(size) {
            Some(more) => {
                io::Seek::seek(file, io::SeekFrom::Start(size)).unwrap();
                file.write_all(&vec![255; more as usize]).unwrap();
            }
            None => file.set_len(new_size).unwrap(),
        }
    }

    /// In any other folder on a share the content doesn't stand under the final name before it is complete, and what is
    /// replaced stays until then.
    #[test]
    fn half_a_file_is_never_there_on_a_share() {
        let t = Temp::new();
        let Some(there) = on_share(&t) else { return };
        let from = t.at("a.bin");
        fs::write(from.to_path_buf(), vec![7; 3 << 20]).unwrap();
        let to = there.join("b.bin").unwrap();
        for replace in [false, true] {
            for stops in [true, false] {
                let mut seen = 0;
                let copied =
                    WindowsFileOps.copy(&from, &to, replace, &JobCtl::new(), &mut |done| {
                        if done == 3 << 20 {
                            return ControlFlow::Continue(());
                        }
                        seen += 1;
                        let names = names(&t);
                        assert!(names.iter().any(|n| n.ends_with(crate::PARTIAL_SUFFIX)));
                        let old = fs::metadata(t.at("b.bin").to_path_buf()).ok();
                        assert_eq!(old.map(|old| old.len()), replace.then_some(3));
                        match stops {
                            true => ControlFlow::Break(()),
                            false => ControlFlow::Continue(()),
                        }
                    });
                assert!(seen > 0);
                assert_eq!(copied.is_err(), stops);
                assert_eq!(names(&t).len(), 1 + usize::from(replace || !stops));
            }
            assert_eq!(
                fs::metadata(t.at("b.bin").to_path_buf()).unwrap().len(),
                3 << 20
            );
            t.file("b.bin", "old");
        }
    }

    /// The content is not all of a file: whatever stops the copy of the rest, such as the mark of the web, the old file
    /// is still there, or nothing.
    #[test]
    fn what_is_replaced_stays_until_everything_is_copied() {
        const SIZE: u64 = 3 << 20;
        let t = Temp::new();
        let from = t.file("a.bin", "");
        for name in ["a.bin", "a.bin:more", "a.bin:other"] {
            fs::write(t.at(name).to_path_buf(), vec![7; SIZE as usize]).unwrap();
        }
        for folder in [Some(t.at("")), on_share(&t)].into_iter().flatten() {
            let to = folder.join("b.bin").unwrap();
            for replace in [false, true] {
                let old = replace.then(|| text(&t.file("b.bin", "old"))).flatten();
                for stop in [SIZE, SIZE + 1, 2 * SIZE, 2 * SIZE + 1, 3 * SIZE] {
                    let copied =
                        WindowsFileOps.copy(&from, &to, replace, &JobCtl::new(), &mut |done| {
                            if done > SIZE {
                                assert_eq!(text(&t.at("b.bin")), old, "at {done}");
                            }
                            match done >= stop {
                                true => ControlFlow::Break(()),
                                false => ControlFlow::Continue(()),
                            }
                        });
                    assert!(copied.unwrap_err().is_cancelled(), "{to} {replace} {stop}");
                    assert_eq!(text(&t.at("b.bin")), old, "{to} {stop}");
                    assert_eq!(names(&t).len(), 1 + usize::from(replace), "{to} {stop}");
                }
                copy_of(&from, &to, replace).unwrap();
                for name in ["b.bin", "b.bin:more", "b.bin:other"] {
                    let there = fs::metadata(t.at(name).to_path_buf()).unwrap();
                    assert_eq!(there.len(), SIZE);
                }
                assert_eq!(names(&t), ["a.bin", "b.bin"]);
                delete(&t.at("b.bin"), true).unwrap();
            }
        }
    }

    #[test]
    fn this_disk_keeps_streams() {
        let t = Temp::new();
        let file = t.file("a.txt", "x");
        assert_eq!(WindowsFileOps.keeps_streams(&t.at("")), Ok(true));
        let mark = format!("{}:Zone.Identifier", file.to_path_buf().display());
        fs::write(mark, "[ZoneTransfer]").unwrap();
        assert_eq!(WindowsFileOps.has_streams(&file), Ok(false));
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
        let delete = || original(&from, &known, &to);
        assert_eq!(delete().unwrap_err().kind(), ErrorKind::Changed, "no copy");
        t.file("b.txt", "on");
        assert_eq!(delete().unwrap_err().kind(), ErrorKind::Changed, "a part");
        copy_of(&from, &to, true).unwrap();
        // The dates of files move on in steps of up to 16 ms, and the test is quicker.
        std::thread::sleep(Duration::from_millis(50));
        fs::write(from.to_path_buf(), "two").unwrap();
        assert_eq!(delete().unwrap_err().kind(), ErrorKind::Changed, "saved");
        assert_eq!(text(&from).as_deref(), Some("two"));
        // The date of a copy of what is there now is that of the original, whatever the listing said.
        copy_of(&from, &to, true).unwrap();
        let (moving, copy) = (entry(&from), entry(&to));
        assert_eq!(moving.created, created);
        assert_ne!(copy.created, created, "a copy is new");
        delete().unwrap();
        assert_eq!((text(&from), text(&to)), (None, Some("two".into())));
        // It has moved, so it is as old as it was. Nothing else about it has changed.
        assert_eq!(entry(&to), Entry { created, ..copy });
        // One file with two paths.
        let itself = original(&to, &entry(&to), &to);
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
        let refused = original(&file, &entry(&file), &there);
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

    /// A preview: closes its file when asked.
    struct Looker(Mutex<Option<File>>);

    impl Looker {
        fn at(path: &LocalPath) -> std::sync::Arc<Self> {
            let file = File::open(path.to_path_buf()).unwrap();
            let looker = std::sync::Arc::new(Self(Mutex::new(Some(file))));
            crate::give_way::register(&looker);
            looker
        }
    }

    impl crate::give_way::GivesWay for Looker {
        fn give_way(&self, _: std::time::Instant) -> bool {
            self.0.lock().take().is_some()
        }
    }

    #[test]
    fn a_preview_is_never_in_the_way() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        let (new, old) = (t.file("new.txt", "new"), t.file("old.txt", "old"));
        let looker = Looker::at(&old);
        // This is what would be in the way.
        let refused = move_file(&new, &old, true).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::AccessDenied);
        copy_of(&new, &old, true).unwrap();
        assert!(looker.0.lock().is_none());
        assert_eq!(text(&old).as_deref(), Some("new"));

        t.file("new.txt", "newer");
        let looker = Looker::at(&old);
        rename(&new, &old, true).unwrap();
        assert!(looker.0.lock().is_none());
        assert_eq!(text(&old).as_deref(), Some("newer"));

        // A folder with the file in it.
        let (folder, other) = (t.at("folder"), t.at("other"));
        fs::create_dir(folder.to_path_buf()).unwrap();
        let _looker = Looker::at(&t.file(r"folder\a.txt", "a"));
        rename(&folder, &other, false).unwrap();
        assert_eq!(text(&t.at(r"other\a.txt")).as_deref(), Some("a"));
    }

    /// The same through a share, where Windows' answers differ. Only an administrator gets to this one.
    #[test]
    fn a_preview_is_not_in_the_way_on_a_share() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        t.file("new.txt", "new");
        t.file("old.txt", "old");
        let share = |name: &str| {
            let text = t.at(name).display().into_owned();
            LocalPath::parse(&format!(r"\\localhost\{}${}", &text[..1], &text[2..])).unwrap()
        };
        let (new, old) = (share("new.txt"), share("old.txt"));
        if let Err(e) = follow(&old) {
            eprintln!("skipped, there is no {old}: {e}");
            return;
        }
        let looker = Looker::at(&old);
        // It asks first, and has to hear that there is something, not that somebody may not.
        for refused in [
            rename(&new, &old, false),
            crate::legacy::move_new(&new, &old),
        ] {
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::AlreadyExists);
        }
        assert!(looker.0.lock().is_some());
        rename(&new, &old, true).unwrap();
        assert_eq!(text(&t.at("old.txt")).as_deref(), Some("new"));

        // Deleted means gone, by both ways that lead here.
        let names = || fs::read_dir(t.0.path()).unwrap().count();
        let looker = Looker::at(&old);
        delete(&old, false).unwrap();
        assert!(looker.0.lock().is_none());
        assert_eq!(names(), 0);
        let (from, copy) = (t.file("from.txt", "x"), t.at("copy.txt"));
        copy_of(&from, &copy, false).unwrap();
        let from = share("from.txt");
        let _looker = Looker::at(&from);
        original(&from, &entry(&from), &copy).unwrap();
        assert_eq!(names(), 1);
    }

    /// Opens a file as another program would.
    fn hold(path: &LocalPath, share: FILE_SHARE_MODE) -> File {
        hold_path(&path.to_path_buf(), share)
    }

    fn hold_path(path: &std::path::Path, share: FILE_SHARE_MODE) -> File {
        let mut options = File::options();
        options.read(true).share_mode(share.0);
        options.open(path).unwrap()
    }

    /// This folder through the share, if there is a way to it.
    fn on_share(t: &Temp) -> Option<LocalPath> {
        let text = t.at("").display().into_owned();
        let there = format!(r"\\localhost\{}${}", &text[..1], &text[2..]);
        let there = LocalPath::parse(&there).unwrap();
        follow(&there)
            .inspect_err(|e| eprintln!("skipped, there is no {there}: {e}"))
            .ok()
            .map(|_| there)
    }

    const ALL: FILE_SHARE_MODE =
        FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);

    /// "In use" is a promise: whoever hears it can leave the file out, and still has it afterwards.
    #[test]
    fn what_is_in_use_on_a_share_stays() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        let Some(share) = on_share(&t) else { return };
        let at = |name: &str| share.join(&NameRef::new(name).to_name()).unwrap();
        for sharing in [ALL, FILE_SHARE_READ, FILE_SHARE_MODE(0)] {
            t.file("a.txt", "still here");
            let a = at("a.txt");
            let held = hold(&a, sharing);
            for _ in 0..2 {
                assert_eq!(delete(&a, true).unwrap_err().kind(), ErrorKind::InUse);
            }
            if sharing == ALL {
                assert_eq!(text(&a).as_deref(), Some("still here"));
                copy_of(&a, &at("copy.txt"), false).unwrap();
                rename(&a, &at("b.txt"), false).unwrap();
                rename(&at("b.txt"), &a, false).unwrap();
                // The last step of a move to another disk is a delete too.
                let refused = original(&a, &entry(&a), &t.at("copy.txt")).unwrap_err();
                assert_eq!(refused.kind(), ErrorKind::InUse);
                delete(&at("copy.txt"), true).unwrap();
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(text(&t.at("a.txt")).as_deref(), Some("still here"));
            delete(&a, true).unwrap();
            assert!(names(&t).is_empty());
        }

        // Read-only, with a second stream, with a second name, with a long path.
        let a = t.file("a.txt", "x");
        set_read_only(&a, true).unwrap();
        let refused = delete(&at("a.txt"), false).unwrap_err();
        assert_eq!(refused.reason(), Some(Reason::ReadOnly));
        delete(&at("a.txt"), true).unwrap();
        t.file("a.txt", "x");
        t.file("a.txt:more", "y");
        delete(&at("a.txt"), false).unwrap();
        t.file("a.txt", "x");
        fs::hard_link(t.at("a.txt").to_path_buf(), t.at("b.txt").to_path_buf()).unwrap();
        delete(&at("a.txt"), false).unwrap();
        assert_eq!(names(&t), ["b.txt"]);
        delete(&at("b.txt"), false).unwrap();
        let long = "n".repeat(200);
        let deep = format!(r"{long}\{long}");
        fs::create_dir_all(t.at(&deep).to_path_buf()).unwrap();
        let file = format!(r"{deep}\a.txt");
        t.file(&file, "x");
        for name in [&file, &deep, &long] {
            let path = LocalPath::parse(&format!(r"{}\{name}", share.display())).unwrap();
            delete(&path, false).unwrap();
        }
        assert!(names(&t).is_empty());
    }

    /// Everybody who looks at a folder has it open.
    #[test]
    fn a_folder_that_is_looked_at_on_a_share_is_deleted() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        let Some(share) = on_share(&t) else { return };
        let folder = share.join(&NameRef::new("folder").to_name()).unwrap();
        fs::create_dir(t.at("folder").to_path_buf()).unwrap();
        let looks = open(&folder, FILE_LIST_DIRECTORY.0, FILE_FLAGS_AND_ATTRIBUTES(0)).unwrap();
        let refused = delete(&folder, false).unwrap_err();
        assert_eq!(refused.reason(), Some(Reason::BeingDeleted));
        drop(looks);
        std::thread::sleep(Duration::from_millis(100));
        assert!(names(&t).is_empty());
    }

    /// A colleague's file, in a folder where everybody may put something. Nobody deletes it, and nobody may say so.
    #[test]
    fn what_is_protected_is_not_being_deleted() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        let icacls = |what: &LocalPath, args: &[&str]| {
            let done = std::process::Command::new("icacls")
                .arg(what.to_path_buf())
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        let on = [Some(t.at("")), on_share(&t)];
        // "Modify" is what people have on shared folders. With "full control" the folder lets them delete anything in it.
        let modify = ["/inheritance:r", "/grant", "*S-1-1-0:(OI)(CI)M"];
        icacls(&t.at(""), &modify);
        for place in on.into_iter().flatten() {
            let at = |name: &str| place.join(&NameRef::new(name).to_name()).unwrap();
            t.file("a.txt", "salaries");
            t.file("mine.txt", "mine");
            // Only for the system: the test also runs as an administrator.
            icacls(
                &t.at("a.txt"),
                &["/inheritance:r", "/grant", "*S-1-5-18:(F)"],
            );
            let (a, mine, b) = (at("a.txt"), at("mine.txt"), at("b.txt"));
            let steps: [(&str, &dyn Fn() -> Result<()>); 8] = [
                ("copy", &|| copy_of(&a, &b, false)),
                ("rename", &|| rename(&a, &b, false)),
                ("copy over it", &|| copy_of(&mine, &a, true)),
                ("move over it", &|| rename(&mine, &a, true)),
                ("extract", &|| crate::legacy::move_new(&a, &b)),
                ("delete", &|| delete(&a, false)),
                ("delete, also read-only", &|| delete(&a, true)),
                ("the end of a move", &|| original(&a, &entry(&mine), &mine)),
            ];
            let said: Vec<_> = steps
                .iter()
                .map(|(what, step)| {
                    let begun = std::time::Instant::now();
                    (what, step(), begun.elapsed())
                })
                .collect();
            icacls(&t.at("a.txt"), &["/reset"]);
            for (what, said, took) in said {
                let refused = said.unwrap_err();
                assert_eq!(refused.kind(), ErrorKind::AccessDenied, "{what}: {refused}");
                assert_eq!(refused.reason(), None, "{what} at {place}");
                // Whoever waits for a file to go takes 300 ms.
                assert!(took < Duration::from_millis(250), "{what}: {took:?}");
            }
            assert_eq!(text(&t.at("a.txt")).as_deref(), Some("salaries"));
            assert_eq!(names(&t), ["a.txt", "mine.txt"]);
        }
        icacls(&t.at(""), &["/reset"]);
    }

    /// Somebody else has deleted it, in the way that waits. No administrator can help.
    #[test]
    fn what_is_being_deleted_is_no_matter_of_permission() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        let on = [Some(t.at("")), on_share(&t)];
        for place in on.into_iter().flatten() {
            let at = |name: &str| place.join(&NameRef::new(name).to_name()).unwrap();
            t.file("new.txt", "new");
            t.file("a.txt", "x");
            let a = at("a.txt");
            let held = hold(&t.at("a.txt"), ALL);
            let theirs = open(&a, DELETE.0, FILE_FLAG_OPEN_REPARSE_POINT).unwrap();
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            set(&theirs, FileDispositionInfo, &info).unwrap();
            drop(theirs);
            let refused = open(&a, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT);
            assert_eq!(refused.unwrap_err().reason(), Some(Reason::BeingDeleted));
            for refused in [
                copy_of(&a, &at("b.txt"), false),
                rename(&a, &at("b.txt"), false),
                rename(&at("new.txt"), &a, true),
                copy_of(&at("new.txt"), &a, true),
                delete(&a, true),
            ] {
                let refused = refused.unwrap_err();
                assert_eq!(refused.reason(), Some(Reason::BeingDeleted), "{refused}");
                assert_eq!(refused.location(), Some(&Location::Local(a.clone())));
            }
            // Without replacing, the name is taken, which is as true.
            for refused in [
                rename(&at("new.txt"), &a, false),
                crate::legacy::move_new(&at("new.txt"), &a),
            ] {
                let refused = refused.unwrap_err();
                assert!(
                    refused.kind() == ErrorKind::AlreadyExists
                        || refused.reason() == Some(Reason::BeingDeleted),
                    "{refused}"
                );
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(names(&t), ["new.txt"]);
        }
    }

    #[test]
    fn a_preview_does_not_keep_what_is_deleted() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        fs::create_dir(t.at("folder").to_path_buf()).unwrap();
        let file = t.file(r"folder\a.txt", "a");
        let _looker = Looker::at(&file);
        delete(&file, false).unwrap();
        delete(&t.at("folder"), false).unwrap();
        assert_eq!(fs::read_dir(t.0.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_file_that_is_open_elsewhere_is_in_use() {
        let _alone = crate::give_way::ALONE.lock();
        let t = Temp::new();
        let (new, old) = (t.file("new.txt", "new"), t.file("old.txt", "old"));
        let with = |share| {
            let mut options = File::options();
            options.read(true).share_mode(share);
            options.open(old.to_path_buf()).unwrap()
        };
        for share in [FILE_SHARE_MODE(0), FILE_SHARE_READ] {
            let open = with(share.0);
            let refused = rename(&new, &old, true).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::InUse);
            drop(open);
            assert_eq!(text(&old).as_deref(), Some("old"));
        }
        // A program that runs: Windows opens it for deleting and refuses to replace it.
        let (program, copy) = (t.at("a.exe"), t.at("b.exe"));
        let command = std::env::var_os("ComSpec").unwrap();
        for to in [&program, &copy] {
            fs::copy(&command, to.to_path_buf()).unwrap();
        }
        let mut runs = std::process::Command::new(program.to_path_buf())
            .args(["/c", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let refused = rename(&copy, &program, true).unwrap_err();
        drop(runs.stdin.take());
        let _ = runs.kill();
        let _ = runs.wait();
        assert_eq!(refused.kind(), ErrorKind::InUse);

        // Somebody who shares everything keeps the old one, where the disk can do that.
        let mut open = with(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);
        rename(&new, &old, true).unwrap();
        assert_eq!(text(&old).as_deref(), Some("new"));
        let mut before = String::new();
        io::Read::read_to_string(&mut open, &mut before).unwrap();
        assert_eq!(before, "old");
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
