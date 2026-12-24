//! What only the shell can do: the recycle bin, and asking for an administrator (windows-shell.md, section 8).
//!
//! `IFileOperation` needs a thread with COM as a single-threaded apartment. Each operation gets its own, which ends
//! with it. The caller waits.

use std::{cell::RefCell, collections::HashMap, fs, thread};

use bex_core::{
    error::{Error, ErrorKind, Result},
    job::JobCtl,
    name::Name,
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, GetVolumeNameForVolumeMountPointW,
            GetVolumePathNameW,
        },
        System::{
            Com::*,
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
            },
        },
        UI::Shell::*,
    },
    core::{HRESULT, Interface, PCWSTR, Ref, implement, w},
};

use super::{error, file_ops, pcwstr, places, text};
use crate::{AdminTask, DriveKind, Owner, Recyclable, RecycleBin, Recycled, fast_ops::FastOps};

/// The recycle bins of the drives of this computer.
pub struct WindowsRecycleBin;

impl RecycleBin for WindowsRecycleBin {
    fn can_recycle(&self, path: &LocalPath) -> Result<Recyclable> {
        if path.is_root() || places::drive_kind(&path.root()) != DriveKind::Fixed {
            return Ok(Recyclable::NoBin);
        }
        // The shell can't open these.
        if !path.works_without_prefix() {
            return Ok(Recyclable::NoBin);
        }
        let bin = Bin::of(path)?;
        if bin.off {
            return Ok(Recyclable::NoBin);
        }
        let about = fs::symlink_metadata(path.to_path_buf()).map_err(Error::from)?;
        // How much is in a folder nobody knows without counting. If it is too much, `recycle` refuses.
        Ok(
            if about.is_dir() || bin.capacity.is_none_or(|most| about.len() <= most) {
                Recyclable::Yes
            } else {
                Recyclable::TooLarge
            },
        )
    }

    fn recycle(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Recycled>> {
        in_apartment(|| {
            let mut done = Vec::with_capacity(items.len());
            // An item without a bin ends the whole operation (see `Sink`). It is taken out, and the rest goes on.
            while done.len() < items.len() {
                match recycle(&items[done.len()..], job, &mut done) {
                    Ok(()) if job.is_cancelled() => break,
                    Ok(()) => {}
                    Err(e) if done.is_empty() => return Err(e),
                    Err(e) if e.is_cancelled() => break,
                    Err(e) => {
                        let failed = |from: &LocalPath| Recycled {
                            from: from.clone(),
                            result: Err(e.clone()),
                        };
                        done.extend(items[done.len()..].iter().map(failed).collect::<Vec<_>>());
                    }
                }
            }
            Ok(done)
        })
    }

    fn restore(&self, items: &[Recycled]) -> Result<Vec<Result<()>>> {
        let results = items.iter().map(restore).collect();
        // SAFETY: takes nothing. Tells the desktop to look whether the bin is empty.
        let _ = unsafe { SHUpdateRecycleBinIcon() };
        Ok(results)
    }
}

// Documented, but missing in the metadata the `windows` crate is made from.
windows_core::link!("shell32.dll" "system" fn SHUpdateRecycleBinIcon() -> HRESULT);

/// The settings of the bin for one volume.
struct Bin {
    off: bool,
    /// The most it holds, in bytes.
    capacity: Option<u64>,
}

impl Bin {
    fn of(path: &LocalPath) -> Result<Self> {
        const POLICY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer");
        let forbidden = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .into_iter()
            .any(|key| dword(key, POLICY, w!("NoRecycleFiles")).is_some_and(|v| v != 0));

        // A volume can be mounted in a folder, and then has a bin of its own there.
        let path = path.to_shell();
        let (mut mount, mut volume) = ([0u16; 512], [0u16; 64]);
        // SAFETY: the texts end with a zero, and Windows is told the size of the buffers.
        unsafe {
            GetVolumePathNameW(pcwstr(&path), &mut mount).map_err(error)?;
            GetVolumeNameForVolumeMountPointW(PCWSTR(mount.as_ptr()), &mut volume)
                .map_err(error)?;
        }
        // `\\?\Volume{guid}\`
        let volume = text(&volume);
        let id = volume
            .strip_prefix(r"\\?\Volume")
            .map(|id| id.trim_end_matches('\\'))
            .unwrap_or_default();
        let key =
            format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{id}");
        let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
        // Neither is there before the bin of this volume was used for the first time.
        let read = |name| dword(HKEY_CURRENT_USER, pcwstr(&key), name);
        Ok(Self {
            off: forbidden || read(w!("NukeOnDelete")).is_some_and(|v| v != 0),
            capacity: read(w!("MaxCapacity")).map(|mb| u64::from(mb) << 20),
        })
    }
}

fn dword(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: both texts end with a zero, and Windows writes at most `size` bytes.
    let read = unsafe {
        RegGetValueW(
            root,
            key,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    (read == ERROR_SUCCESS).then_some(value)
}

/// Runs something on a new thread that shell objects can live on, and waits for it.
fn in_apartment<T: Send>(run: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    thread::scope(|scope| {
        let thread = thread::Builder::new()
            .name("bex-fileop-shell".into())
            .spawn_scoped(scope, || {
                // SAFETY: first COM call on a thread of ours. Every object is made and dropped inside `run`, so none
                // is left when COM ends.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                    .ok()
                    .map_err(error)?;
                let result = run();
                // SAFETY: belongs to the call above.
                unsafe { CoUninitialize() };
                result
            })?;
        thread
            .join()
            .unwrap_or_else(|_| Err(Error::other("the shell operation panicked")))
    })
}

fn shell_item(path: &LocalPath) -> Result<IShellItem> {
    let path = path.to_shell();
    // SAFETY: the text ends with a zero.
    unsafe { SHCreateItemFromParsingName(pcwstr(&path), None) }.map_err(shell_error)
}

fn path_of(item: &IShellItem) -> Option<LocalPath> {
    // SAFETY: Windows allocates the text, which is read once and then freed.
    unsafe {
        let name = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok()?;
        let path = LocalPath::from_utf16(name.as_wide());
        CoTaskMemFree(Some(name.0.cast()));
        path
    }
}

/// Recycles until the end or until an item can't be. Adds an answer for each item it got to, in order.
fn recycle(items: &[LocalPath], job: &JobCtl, done: &mut Vec<Recycled>) -> Result<()> {
    let answer = |from: &LocalPath, result| Recycled {
        from: from.clone(),
        result,
    };
    // SAFETY: COM is ready on this thread, and all objects stay on it.
    let operation: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }.map_err(error)?;
    // RECYCLEONDELETE replaces ALLOWUNDO since Windows 8. NOCONFIRMATION is needed too: without it a volume that has
    // no bin opens a modal box, SILENT or not. What prevents deleting for good is `PreDeleteItem` below.
    let flags =
        FOF_NOERRORUI | FOF_SILENT | FOF_NOCONFIRMATION | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD;
    // SAFETY: only sets numbers.
    unsafe { operation.SetOperationFlags(flags) }.map_err(error)?;

    let mut queued: Vec<&LocalPath> = Vec::new();
    let mut names = HashMap::new();
    let mut early: HashMap<usize, Error> = HashMap::new();
    for (at, item) in items.iter().enumerate() {
        job.checkpoint()?;
        let queue = shell_item(item).and_then(|shell_item| {
            // The sink gets paths as the shell writes them.
            let name = path_of(&shell_item).unwrap_or_else(|| item.clone());
            // SAFETY: both objects belong to this thread.
            unsafe { operation.DeleteItem(&shell_item, None) }.map_err(shell_error)?;
            names.insert(folded(&name), at);
            Ok(())
        });
        if let Err(e) = queue {
            early.insert(at, e);
        }
        queued.push(item);
    }
    let answers: RefCell<HashMap<usize, Result<LocalPath>>> =
        RefCell::new(early.into_iter().map(|(at, e)| (at, Err(e))).collect());
    let shared = Shared {
        job: std::ptr::from_ref(job),
        names,
        answers,
        refused: RefCell::new(None),
    };
    let sink = Sink(shared);
    let sink: IFileOperationProgressSink = sink.into();
    // SAFETY: the sink holds a pointer to `job`, which outlives `PerformOperations`. After `Unadvise` and at the end of
    // this function nobody calls it any more.
    let performed = unsafe {
        let cookie = operation.Advise(&sink).map_err(error)?;
        let performed = operation.PerformOperations();
        let _ = operation.Unadvise(cookie);
        performed
    };
    let shared = &sink.cast_object_ref::<Sink>().map_err(error)?.0;
    let mut answers = shared.answers.borrow_mut();
    let refused = shared.refused.borrow_mut().take();
    if let Some(at) = refused {
        answers.insert(
            at,
            Err(Error::unsupported().with_text("the recycle bin can't take it")),
        );
    }
    let before = done.len();
    for (at, item) in queued.into_iter().enumerate() {
        match answers.remove(&at) {
            Some(result) => done.push(answer(item, result)),
            // Not reached any more: the operation ended with the refused item, or was cancelled.
            None if refused.is_some() || job.is_cancelled() => break,
            None => {
                let e = match &performed {
                    Err(e) => shell_error(e.clone()),
                    Ok(()) => Error::other("Windows didn't say what became of it"),
                };
                done.push(answer(item, Err(e)));
            }
        }
    }
    if done.len() == before && !job.is_cancelled() {
        // Nothing at all happened. Say so rather than try forever.
        return performed.map_err(shell_error);
    }
    Ok(())
}

fn folded(path: &LocalPath) -> String {
    bex_core::location::Location::Local(path.clone()).folder_key()
}

fn restore(item: &Recycled) -> Result<()> {
    let bin = item.result.as_ref().map_err(Clone::clone)?;
    let mut moved = file_ops::rename(bin, &item.from, false);
    if let Err(e) = &moved
        && e.kind() == ErrorKind::NotFound
        && file_ops::WindowsFileOps.is_link(bin).is_ok()
        && let Some(folder) = item.from.parent()
    {
        // The folder it was in is gone. Explorer brings it back too.
        fs::create_dir_all(folder.to_path_buf())?;
        moved = file_ops::rename(bin, &item.from, false);
    }
    moved?;
    // `$R…` is the item and `$I…` says where it came from. Without the item it would stay in the bin as a dead entry.
    if let (Some(folder), Some(name)) = (bin.parent(), bin.file_name())
        && let Some(rest) = name.as_bytes().strip_prefix(b"$R")
        && let Some(name) = Name::from_wtf8(&[b"$I", rest].concat())
        && let Some(record) = folder.join(&name)
        && let Err(e) = file_ops::delete(&record, true)
    {
        log::warn!("the bin keeps a dead entry: {e}");
    }
    Ok(())
}

struct Shared {
    job: *const JobCtl,
    /// Which item a path of the shell is.
    names: HashMap<String, usize>,
    answers: RefCell<HashMap<usize, Result<LocalPath>>>,
    /// The item that would have been deleted for good.
    refused: RefCell<Option<usize>>,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Shared);

impl Sink {
    fn job(&self) -> &JobCtl {
        // SAFETY: see where the sink is made. The shell calls us on our own thread, inside `PerformOperations`.
        unsafe { &*self.0.job }
    }

    fn index(&self, item: Ref<IShellItem>) -> Option<usize> {
        self.0
            .names
            .get(&folded(&path_of(item.ok().ok()?)?))
            .copied()
    }
}

type Answer = windows::core::Result<()>;

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Answer {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Answer {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        Ok(())
    }

    /// The guard. Without the flag, the shell is about to delete for good: there is no bin on this volume, it is
    /// switched off, or the item doesn't fit. An error here ends the operation, and the item stays.
    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> Answer {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            *self.0.refused.borrow_mut() = self.index(item);
            return Err(E_ABORT.into());
        }
        if self.job().checkpoint().is_err() {
            return Err(COPYENGINE_E_USER_CANCELLED.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        result: HRESULT,
        new: Ref<IShellItem>,
    ) -> Answer {
        let Some(at) = self.index(item) else {
            return Ok(()); // something inside a folder
        };
        // On success, `new` is the item in the bin.
        let answer = match (result.ok(), new.as_ref().and_then(path_of)) {
            (Err(e), _) => Err(shell_error(e)),
            (Ok(()), Some(new)) => Ok(new),
            (Ok(()), None) => Err(Error::other("Windows didn't say where it went")),
        };
        if answer.is_ok() {
            self.job().stats.add_items(1);
        }
        self.0.answers.borrow_mut().insert(at, answer);
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Answer {
        if self.job().is_cancelled() {
            return Err(COPYENGINE_E_USER_CANCELLED.into());
        }
        Ok(())
    }
    fn ResetTimer(&self) -> Answer {
        Ok(())
    }
    fn PauseTimer(&self) -> Answer {
        Ok(())
    }
    fn ResumeTimer(&self) -> Answer {
        Ok(())
    }
}

/// The copy engine of the shell has its own codes. The same things have ordinary ones, which the UI knows.
fn shell_error(e: windows::core::Error) -> Error {
    let code = match e.code() {
        COPYENGINE_E_USER_CANCELLED | COPYENGINE_E_CANCELLED => ERROR_CANCELLED,
        COPYENGINE_E_ACCESS_DENIED_SRC
        | COPYENGINE_E_ACCESS_DENIED_DEST
        | COPYENGINE_E_ACCESSDENIED_READONLY
        | COPYENGINE_E_REQUIRES_ELEVATION => ERROR_ACCESS_DENIED,
        COPYENGINE_E_SHARING_VIOLATION_SRC | COPYENGINE_E_SHARING_VIOLATION_DEST => {
            ERROR_SHARING_VIOLATION
        }
        COPYENGINE_E_PATH_NOT_FOUND_SRC | COPYENGINE_E_PATH_NOT_FOUND_DEST => ERROR_PATH_NOT_FOUND,
        COPYENGINE_E_NET_DISCONNECT_SRC | COPYENGINE_E_NET_DISCONNECT_DEST => ERROR_NETNAME_DELETED,
        COPYENGINE_E_DISK_FULL | COPYENGINE_E_DISK_FULL_CLEAN => ERROR_DISK_FULL,
        COPYENGINE_E_ALREADY_EXISTS_NORMAL
        | COPYENGINE_E_ALREADY_EXISTS_READONLY
        | COPYENGINE_E_ALREADY_EXISTS_SYSTEM
        | COPYENGINE_E_ALREADY_EXISTS_FOLDER => ERROR_ALREADY_EXISTS,
        COPYENGINE_E_RECYCLE_FORCE_NUKE
        | COPYENGINE_E_RECYCLE_SIZE_TOO_BIG
        | COPYENGINE_E_RECYCLE_PATH_TOO_LONG
        | COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => {
            return Error::unsupported().with_code(e.code().0 as u32);
        }
        COPYENGINE_E_PATH_TOO_DEEP_SRC | COPYENGINE_E_PATH_TOO_DEEP_DEST => {
            ERROR_FILENAME_EXCED_RANGE
        }
        _ => return error(e),
    };
    Error::from_windows(code.0)
}

/// Lets the shell do what needs an administrator. It asks with Windows' own prompt, once for all tasks.
pub fn as_administrator(owner: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
    in_apartment(|| {
        // SAFETY: COM is ready on this thread, and all objects stay on it.
        let operation: IFileOperation =
            unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }.map_err(error)?;
        // NOCONFIRMATION also means "yes, replace it". `queue` leaves out what must not replace anything.
        let flags = FOF_NOERRORUI
            | FOF_SILENT
            | FOF_NOCONFIRMATION
            | FOF_NOCONFIRMMKDIR
            | FOFX_SHOWELEVATIONPROMPT
            | FOFX_REQUIREELEVATION;
        // SAFETY: only sets numbers.
        unsafe {
            operation.SetOperationFlags(flags).map_err(error)?;
            if owner != Owner::NONE {
                let _ = operation.SetOwnerWindow(HWND(owner.0 as *mut _));
            }
        }
        let mut results: Vec<Result<()>> =
            tasks.iter().map(|task| queue(&operation, task)).collect();
        // SAFETY: as above.
        let performed = unsafe { operation.PerformOperations() };
        // SAFETY: as above.
        let aborted = unsafe { operation.GetAnyOperationsAborted() }.is_ok_and(|a| a.as_bool());
        match performed {
            Err(e) => {
                let e = shell_error(e);
                if e.is_cancelled() {
                    return Err(e);
                }
                results
                    .iter_mut()
                    .filter(|r| r.is_ok())
                    .for_each(|r| *r = Err(e.clone()));
            }
            Ok(()) if aborted => return Err(Error::cancelled()),
            Ok(()) => {}
        }
        Ok(results)
    })
}

fn queue(operation: &IFileOperation, task: &AdminTask) -> Result<()> {
    let wide = |name: &Name| {
        let mut units = name.as_ref().to_utf16();
        units.push(0);
        units
    };
    let (target, replace) = match task {
        AdminTask::Copy {
            into,
            name,
            replace,
            ..
        }
        | AdminTask::Move {
            into,
            name,
            replace,
            ..
        } => (into.join(name), *replace),
        AdminTask::NewFolder { into, name } | AdminTask::NewFile { into, name } => {
            (into.join(name), false)
        }
        AdminTask::Delete(_) => (None, true),
    };
    if !replace && target.is_some_and(|target| fs::symlink_metadata(target.to_path_buf()).is_ok()) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    // SAFETY: the texts end with a zero and are copied during the call, and all objects belong to this thread.
    unsafe {
        match task {
            AdminTask::Copy {
                from, into, name, ..
            } => operation.CopyItem(
                &shell_item(from)?,
                &shell_item(into)?,
                pcwstr(&wide(name)),
                None,
            ),
            AdminTask::Move {
                from, into, name, ..
            } => operation.MoveItem(
                &shell_item(from)?,
                &shell_item(into)?,
                pcwstr(&wide(name)),
                None,
            ),
            AdminTask::Delete(path) => operation.DeleteItem(&shell_item(path)?, None),
            AdminTask::NewFolder { into, name } => operation.NewItem(
                &shell_item(into)?,
                FILE_ATTRIBUTE_DIRECTORY.0,
                pcwstr(&wide(name)),
                PCWSTR::null(),
                None,
            ),
            AdminTask::NewFile { into, name } => operation.NewItem(
                &shell_item(into)?,
                FILE_ATTRIBUTE_NORMAL.0,
                pcwstr(&wide(name)),
                PCWSTR::null(),
                None,
            ),
        }
    }
    .map_err(shell_error)
}
