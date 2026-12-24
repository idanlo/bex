//! What only the shell can do: the recycle bin, and asking for an administrator (windows-shell.md, section 8).
//!
//! `IFileOperation` needs a thread with COM as a single-threaded apartment. Each operation gets its own, which ends
//! with it. The caller waits.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs,
    ops::{ControlFlow, Range},
    rc::Rc,
    thread,
};

use bex_core::{
    backend::Backend,
    error::{Error, ErrorKind, Reason, Result},
    job::{Cancel, JobCtl},
    location::Location,
    name::Name,
    path::LocalPath,
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, GetDiskFreeSpaceExW,
            GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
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
        let place = Place::of(path)?;
        Ok(match place.bin {
            Some(bin) if bin.takes(measure(path, bin.capacity)?) => Recyclable::Yes,
            Some(_) => Recyclable::TooLarge,
            None => Recyclable::NoBin,
        })
    }

    fn recycle(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Recycled>> {
        in_apartment(|| {
            let mut answers: Vec<Option<Result<LocalPath>>> = items.iter().map(|_| None).collect();
            // Windows must not even see what doesn't fit (see `Sink::PreDeleteItem`).
            let mut places = Places::default();
            for (answer, item) in answers.iter_mut().zip(items) {
                if job.checkpoint().is_err() {
                    break;
                }
                *answer = places.refuses(item).err().map(Err);
            }
            recycle_in_halves(items, job, &mut answers)?;
            let answer = |(from, result): (&LocalPath, Option<_>)| {
                Some(Recycled {
                    from: from.clone(),
                    result: result?,
                })
            };
            Ok(items.iter().zip(answers).filter_map(answer).collect())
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

/// What Windows does with items that are deleted from a certain folder.
struct Place {
    /// `None` if they would be deleted for good.
    bin: Option<Bin>,
}

/// The bin of one volume, for this person.
#[derive(Clone)]
struct Bin {
    /// `{guid}`
    volume: Rc<str>,
    /// The most it holds, in bytes.
    capacity: u64,
}

impl Bin {
    fn takes(&self, size: u64) -> bool {
        size <= self.capacity
    }
}

impl Place {
    fn of(path: &LocalPath) -> Result<Self> {
        let none = Ok(Self { bin: None });
        // The shell can't open names that need the prefix.
        if path.is_root()
            || places::drive_kind(&path.root()) != DriveKind::Fixed
            || !path.works_without_prefix()
        {
            return none;
        }
        const POLICY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer");
        let forbidden = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .into_iter()
            .any(|key| dword(key, POLICY, w!("NoRecycleFiles")).is_some_and(|v| v != 0));
        if forbidden {
            return none;
        }

        // A volume can be mounted in a folder, and then has a bin of its own there. The folder it is mounted in belongs
        // to the volume above.
        let folder = path.parent().unwrap_or_else(|| path.clone()).to_shell();
        let (mut mount, mut volume) = ([0u16; 512], [0u16; 64]);
        // SAFETY: the texts end with a zero, and Windows is told the size of the buffers.
        unsafe {
            GetVolumePathNameW(pcwstr(&folder), &mut mount).map_err(error)?;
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
        let read = |name| dword(HKEY_CURRENT_USER, pcwstr(&key), name);
        if read(w!("NukeOnDelete")).is_some_and(|v| v != 0) {
            return none;
        }
        let capacity = match read(w!("MaxCapacity")) {
            Some(mb) => u64::from(mb) << 20,
            // Not there before the bin of this volume was used for the first time.
            None => {
                let mut size = 0;
                // SAFETY: the text ends with a zero, and `size` is a number of ours.
                unsafe { GetDiskFreeSpaceExW(PCWSTR(mount.as_ptr()), None, Some(&mut size), None) }
                    .map_err(error)?;
                default_capacity(size)
            }
        };
        Ok(Self {
            bin: Some(Bin {
                volume: id.into(),
                capacity,
            }),
        })
    }
}

/// What Windows gives the bin of a disk of this size: a tenth of the first 40 GB, a twentieth of the rest.
fn default_capacity(disk: u64) -> u64 {
    const FIRST: u64 = 40 << 30;
    disk.min(FIRST) / 10 + disk.saturating_sub(FIRST) / 20
}

/// Bytes in an item with everything in it. Stops counting above `enough`. Links count as nothing.
fn measure(path: &LocalPath, enough: u64) -> Result<u64> {
    let about = fs::symlink_metadata(path.to_path_buf())?;
    if about.is_symlink() {
        return Ok(0);
    }
    if !about.is_dir() {
        return Ok(about.len());
    }
    let mut total = 0;
    let disk = super::disk::LocalBackend::new(path.root());
    disk.walk(
        &Location::Local(path.clone()),
        &Cancel::new(),
        &mut |_, entries| {
            // What can't be read can't be measured. Windows will say what it thinks of it.
            let entries = entries.unwrap_or_default();
            total += entries.iter().map(|entry| entry.size).sum::<u64>();
            match total > enough {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        },
    )?;
    Ok(total)
}

/// The bins that the items of one call go to.
#[derive(Default)]
struct Places {
    last: Option<(LocalPath, Option<Bin>)>,
    /// What this call has put into each so far. A full bin drops the oldest, and that would be our own first items.
    sizes: HashMap<Rc<str>, u64>,
}

impl Places {
    /// Fails if an item can't be recycled.
    fn refuses(&mut self, item: &LocalPath) -> Result<()> {
        let folder = item.parent().unwrap_or_else(|| item.clone());
        let bin = match &self.last {
            Some((last, bin)) if *last == folder && item.works_without_prefix() => bin.clone(),
            _ => {
                let bin = Place::of(item)?.bin;
                self.last = Some((folder, bin.clone()));
                bin
            }
        };
        let bin = bin.ok_or_else(Error::unsupported)?;
        let size = measure(item, bin.capacity)?;
        let used = self.sizes.entry(bin.volume.clone()).or_default();
        if !bin.takes(used.saturating_add(size)) {
            return Err(Error::because(Reason::TooLarge));
        }
        *used += size;
        Ok(())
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

/// How one operation of the shell ended.
enum End {
    /// Something in it would have been deleted for good, so it was stopped.
    Refused,
    /// It came to its end. The error is for items that nobody said anything about.
    Ran(Error),
}

/// Recycles the items without an answer. `Err` if nothing could be done.
///
/// Windows judges a whole operation at once: with one item in it that it wants to delete for good, it accuses another.
/// So one that was refused is done again in halves, until each item stands for itself.
fn recycle_in_halves(
    items: &[LocalPath],
    job: &JobCtl,
    answers: &mut [Option<Result<LocalPath>>],
) -> Result<()> {
    let left = |range: &Range<usize>, answers: &[Option<_>]| -> Vec<usize> {
        range.clone().filter(|&at| answers[at].is_none()).collect()
    };
    let all = 0..items.len();
    let mut waiting = vec![all];
    while let Some(range) = waiting.pop() {
        let these = left(&range, answers);
        if these.is_empty() || job.is_cancelled() {
            continue;
        }
        let end = recycle(items, &these, job, answers)?;
        if job.is_cancelled() {
            break;
        }
        let e = match end {
            End::Refused if these.len() > 1 => {
                let middle = these[these.len() / 2];
                waiting.extend([middle..range.end, range.start..middle]);
                continue;
            }
            End::Refused => Error::unsupported().with_text("the bin can't take it"),
            End::Ran(e) => e,
        };
        for at in left(&range, answers) {
            answers[at] = Some(Err(e.clone()));
        }
    }
    Ok(())
}

/// Recycles `these` of the items in one operation, and puts down what became of them.
fn recycle(
    items: &[LocalPath],
    these: &[usize],
    job: &JobCtl,
    answers: &mut [Option<Result<LocalPath>>],
) -> Result<End> {
    // SAFETY: COM is ready on this thread, and all objects stay on it.
    let operation: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }.map_err(error)?;
    // RECYCLEONDELETE replaces ALLOWUNDO since Windows 8. NOCONFIRMATION is needed too: without it a volume that has
    // no bin opens a modal box, SILENT or not. What prevents deleting for good is `PreDeleteItem` below.
    let flags =
        FOF_NOERRORUI | FOF_SILENT | FOF_NOCONFIRMATION | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD;
    // SAFETY: only sets numbers.
    unsafe { operation.SetOperationFlags(flags) }.map_err(error)?;

    let mut names = HashMap::new();
    for &at in these {
        let queued = shell_item(&items[at]).and_then(|shell_item| {
            // The sink gets paths as the shell writes them.
            let name = path_of(&shell_item).unwrap_or_else(|| items[at].clone());
            // SAFETY: both objects belong to this thread.
            unsafe { operation.DeleteItem(&shell_item, None) }.map_err(shell_error)?;
            names.insert(folded(&name), at);
            Ok(())
        });
        if let Err(e) = queued {
            answers[at] = Some(Err(e));
        }
    }
    if names.is_empty() {
        return Ok(End::Ran(Error::unsupported()));
    }
    let sink = Sink(Shared {
        job: std::ptr::from_ref(job),
        names,
        answers: RefCell::default(),
        refused: Cell::new(false),
    });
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
    for (at, answer) in shared.answers.take() {
        answers[at] = Some(answer);
    }
    if shared.refused.get() {
        return Ok(End::Refused);
    }
    Ok(End::Ran(match performed {
        Err(e) => shell_error(e),
        Ok(()) => Error::other("Windows didn't say what became of it"),
    }))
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
    /// Something would have been deleted for good.
    refused: Cell<bool>,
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
    /// switched off, or something in the operation doesn't fit.
    ///
    /// **The first refusal is final.** After one, the shell tries the same item again, now with the flag, and deletes a
    /// file that is too large for the bin for good all the same. Others have measured that, and lost files to it.
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Answer {
        if self.0.refused.get() || flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.0.refused.set(true);
            return Err(ERROR_CANCELLED.to_hresult().into());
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
        if self.0.refused.get() && result.is_err() {
            return Ok(()); // because of us. It gets another try, with fewer others.
        }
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

#[cfg(test)]
mod tests {
    use std::{fs::File, os::windows::io::AsRawHandle, path::PathBuf};

    use windows::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};

    use super::*;

    /// Three small files around one that no bin can take, which costs no room.
    fn files(folder: &tempfile::TempDir) -> (Vec<LocalPath>, impl Fn() -> Vec<String>) {
        let at = |name: &str| folder.path().join(name);
        for name in ["1", "2", "4"] {
            fs::write(at(name), name).unwrap();
        }
        let big = File::create(at("3")).unwrap();
        // SAFETY: this code takes and gives nothing.
        unsafe {
            let handle = HANDLE(big.as_raw_handle());
            DeviceIoControl(handle, FSCTL_SET_SPARSE, None, 0, None, 0, None, None).unwrap();
        }
        big.set_len(2 << 40).unwrap();
        let paths = ["1", "2", "3", "4"].map(|name| LocalPath::from_path(&at(name)).unwrap());
        let folder: PathBuf = folder.path().into();
        let left = move || {
            let names = fs::read_dir(&folder).unwrap();
            let mut names: Vec<_> = names
                .map(|item| item.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        (paths.into(), left)
    }

    #[test]
    fn what_is_too_large_stays_and_the_rest_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let (paths, left) = files(&folder);
        let bin = WindowsRecycleBin;
        assert_eq!(bin.can_recycle(&paths[0]).unwrap(), Recyclable::Yes);
        assert_eq!(bin.can_recycle(&paths[2]).unwrap(), Recyclable::TooLarge);
        let whole = LocalPath::from_path(folder.path()).unwrap();
        assert_eq!(bin.can_recycle(&whole).unwrap(), Recyclable::TooLarge);

        let job = JobCtl::new();
        let done = bin.recycle(&paths, &job).unwrap();
        assert_eq!(left(), ["3"]);
        assert_eq!((done.len(), job.stats.read().items_done), (4, 3));
        let refused = done[2].result.as_ref().unwrap_err();
        assert_eq!(refused.reason(), Some(Reason::TooLarge));
        let mut back: Vec<_> = done.into_iter().filter(|one| one.result.is_ok()).collect();
        assert!(bin.restore(&back).unwrap().iter().all(|r| r.is_ok()));
        assert_eq!(left(), ["1", "2", "3", "4"]);
        assert_eq!(fs::read_to_string(folder.path().join("4")).unwrap(), "4");
        // Nothing of it is in the bin any more.
        back.truncate(1);
        assert!(bin.restore(&back).unwrap()[0].is_err());
    }

    /// The same without looking at sizes first: what if Windows sees it after all.
    #[test]
    fn the_first_refusal_is_final() {
        let folder = tempfile::tempdir().unwrap();
        let (paths, left) = files(&folder);
        let mut answers: Vec<_> = paths.iter().map(|_| None).collect();
        in_apartment(|| recycle_in_halves(&paths, &JobCtl::new(), &mut answers)).unwrap();
        assert_eq!(left(), ["3"], "{answers:?}");
        let went: Vec<_> = answers
            .iter()
            .map(|a| a.as_ref().is_some_and(|a| a.is_ok()))
            .collect();
        assert_eq!(went, [true, true, false, true], "{answers:?}");
        let back: Vec<_> = paths
            .iter()
            .zip(answers)
            .filter_map(|(from, bin)| {
                Some(Recycled {
                    from: from.clone(),
                    result: Ok(bin?.ok()?),
                })
            })
            .collect();
        let restored = WindowsRecycleBin.restore(&back).unwrap();
        assert!(restored.iter().all(|r| r.is_ok()), "{restored:?}");
        assert_eq!(left(), ["1", "2", "3", "4"]);
    }

    #[test]
    fn no_bin_on_a_share() {
        let share = LocalPath::parse(r"\\localhost\C$\Users").unwrap();
        assert_eq!(
            WindowsRecycleBin.can_recycle(&share).unwrap(),
            Recyclable::NoBin
        );
    }

    #[test]
    fn how_much_a_bin_takes() {
        const GB: u64 = 1 << 30;
        assert_eq!(default_capacity(20 * GB), 2 * GB);
        assert_eq!(default_capacity(1000 * GB), 52 * GB);
    }
}
