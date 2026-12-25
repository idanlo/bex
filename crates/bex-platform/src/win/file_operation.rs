//! The recycle bin, and asking for an administrator (windows-shell.md, section 8). What only the shell can do is here;
//! most items go to the bin without it, see [`bin_folder`](super::bin_folder).
//!
//! `IFileOperation` needs a thread with COM as a single-threaded apartment. Each operation gets its own, which ends
//! with it. The caller waits.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs,
    ops::ControlFlow,
    rc::Rc,
    thread,
    time::Instant,
};

use bex_core::{
    backend::Backend,
    entry::Attrs,
    error::{Error, ErrorKind, Reason, Result},
    job::{Cancel, JobCtl},
    location::Location,
    name::{Name, NameRef},
    path::LocalPath,
};
use parking_lot::Mutex;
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
    core::{ComObject, HRESULT, Interface, PCWSTR, Ref, implement, w},
};

use super::{bin_folder::BinFolder, error, file_ops, pcwstr, places, text};
use crate::{
    AdminTask, DriveKind, Owner, Recyclable, RecycleBin, Recycled, fast_ops::FastOps,
    give_way::give_way, refusal::Refusal,
};

/// The recycle bins of the drives of this computer.
pub struct WindowsRecycleBin;

impl RecycleBin for WindowsRecycleBin {
    fn can_recycle(&self, path: &LocalPath) -> Result<Recyclable> {
        Ok(match Bin::of(path)? {
            Some(bin) if measure(path, bin.capacity, &Cancel::new())?.bytes <= bin.capacity => {
                Recyclable::Yes
            }
            Some(_) => Recyclable::TooLarge,
            None => Recyclable::NoBin,
        })
    }

    fn recycle(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Recycled>> {
        let mut bins = Bins::default();
        let mut done = Vec::with_capacity(items.len());
        for item in items {
            if job.checkpoint().is_err() {
                break;
            }
            let result = bins.take(item, job);
            if job.is_cancelled() && result.is_err() {
                break;
            }
            if result.is_ok() {
                job.stats.add_items(1);
            }
            done.push(Recycled {
                from: item.clone(),
                result,
            });
        }
        look_at_the_bin_again();
        Ok(done)
    }

    fn restore(&self, items: &[Recycled]) -> Result<Vec<Result<()>>> {
        let results = items.iter().map(restore).collect();
        look_at_the_bin_again();
        Ok(results)
    }

    fn make_room(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Result<LocalPath>>> {
        let mut bins = Bins::default();
        Ok(items.iter().map(|item| bins.reserve(item, job)).collect())
    }

    fn forget(&self, place: &LocalPath) {
        drop_record(place);
        look_at_the_bin_again();
    }
}

/// Its icon on the desktop says whether it is empty.
fn look_at_the_bin_again() {
    // SAFETY: takes nothing.
    let _ = unsafe { SHUpdateRecycleBinIcon() };
}

// Documented, but missing in the metadata the `windows` crate is made from.
windows_core::link!("shell32.dll" "system" fn SHUpdateRecycleBinIcon() -> HRESULT);

/// The bin that the items of a folder go to.
#[derive(Clone)]
struct Bin {
    /// `{guid}` of the volume.
    volume: Rc<str>,
    /// Where the volume is mounted, with a slash and a zero at the end.
    mount: Rc<[u16]>,
    /// The most it holds, in bytes.
    capacity: u64,
}

impl Bin {
    /// `None` if Windows would delete the item for good.
    fn of(path: &LocalPath) -> Result<Option<Self>> {
        if path.is_root()
            || places::drive_kind(&path.root()) != DriveKind::Fixed
            || places::is_substituted(&path.root())
            || has_odd_name(path)
        {
            return Ok(None);
        }
        const POLICY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer");
        let policy = |name| {
            [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
                .into_iter()
                .find_map(|key| dword(key, POLICY, name))
        };
        if policy(w!("NoRecycleFiles")).is_some_and(|v| v != 0) {
            return Ok(None);
        }

        // A volume can be mounted in a folder, and then has a bin of its own there. The folder it is mounted in belongs
        // to the volume above.
        let folder = path.parent().unwrap_or_else(|| path.clone());
        // Without the prefix Windows takes no long paths here. With it, the answer has it too, which does no harm.
        let folder = match folder.works_without_prefix() {
            true => folder.to_shell(),
            false => folder.to_win32(),
        };
        let (mut mount, mut volume) = ([0u16; 512], [0u16; 64]);
        // SAFETY: the texts end with a zero, and Windows is told the size of the buffers.
        let named = unsafe {
            GetVolumePathNameW(pcwstr(&folder), &mut mount).map_err(error)?;
            GetVolumeNameForVolumeMountPointW(PCWSTR(mount.as_ptr()), &mut volume)
        };
        if named.is_err() {
            return Ok(None); // a disk that Windows has no name for, such as some that are only in memory
        }
        let bins = LocalPath::parse(&text(&mount)).and_then(|at| at.join(&name("$Recycle.Bin")));
        if bins.is_none_or(|bins| path.is_inside(&bins)) {
            return Ok(None);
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
        let setting = |name| dword(HKEY_CURRENT_USER, pcwstr(&key), name);
        if setting(w!("NukeOnDelete")).is_some_and(|v| v != 0) {
            return Ok(None);
        }
        let mut size = 0;
        // SAFETY: the text ends with a zero, and `size` is a number of ours.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(mount.as_ptr()), None, Some(&mut size), None) }
            .map_err(error)?;
        // The setting isn't there before the bin of this volume was used for the first time.
        let set = setting(w!("MaxCapacity"));
        let mut capacity = set.map_or_else(|| default_capacity(size), |mb| u64::from(mb) << 20);
        if let Some(percent) = policy(w!("RecycleBinSize")) {
            capacity = capacity.min(size / 100 * u64::from(percent));
        }
        let end = mount.iter().position(|&unit| unit == 0).unwrap_or_default();
        Ok(Some(Self {
            volume: id.into(),
            mount: mount[..=end].into(),
            capacity,
        }))
    }
}

/// Whether plain Win32 paths can't lead there, however short they are. Explorer can't open such names, also not in the
/// bin. A path that is only too long is no trouble: the item gets a short one there.
fn has_odd_name(path: &LocalPath) -> bool {
    let ends_oddly = |name: &[u8]| name.ends_with(b".") || name.ends_with(b" ");
    path.components()
        .any(|name| ends_oddly(name.as_bytes()) || name.is_reserved())
}

fn name(text: &str) -> Name {
    NameRef::new(text).to_name()
}

/// What Windows gives the bin of a disk of this size: a tenth of the first 40 GB, a twentieth of the rest.
fn default_capacity(disk: u64) -> u64 {
    const FIRST: u64 = 40 << 30;
    disk.min(FIRST) / 10 + disk.saturating_sub(FIRST) / 20
}

/// What an item is, with everything in it.
#[derive(Default)]
struct Measured {
    bytes: u64,
    /// The shell knows what to do with it, and we don't: a file that is only in the cloud, or a folder with a meaning.
    special: bool,
}

/// Stops counting above `enough`. Links count as nothing.
fn measure(path: &LocalPath, enough: u64, cancel: &Cancel) -> Result<Measured> {
    let disk = super::disk::LocalBackend::new(path.root());
    let at = Location::Local(path.clone());
    let entry = disk.stat(&at)?;
    let mut all = Measured::default();
    if entry.attrs.is_link() {
        return Ok(all);
    }
    all.special = entry.attrs.is_dehydrated();
    if !entry.kind.is_container() {
        all.bytes = entry.size;
        return Ok(all);
    }
    // Windows marks its own folders with these, such as Documents.
    all.special |= entry.attrs.intersects(Attrs::READ_ONLY | Attrs::SYSTEM);
    disk.walk(&at, cancel, &mut |_, entries| {
        // What can't be read can't be measured. It goes along with its folder.
        for entry in entries.unwrap_or_default() {
            all.bytes += entry.size;
            all.special |= entry.attrs.is_dehydrated();
        }
        match all.bytes > enough {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(()),
        }
    })?;
    cancel.check()?;
    Ok(all)
}

/// The bins that the items of one call go to.
#[derive(Default)]
struct Bins {
    /// Items mostly come from one folder.
    last: Option<(LocalPath, Option<Bin>)>,
    volumes: HashMap<Rc<str>, Volume>,
}

#[derive(Default)]
struct Volume {
    folder: Option<BinFolder>,
    /// Bytes in the bin, once it is known.
    holds: Option<u64>,
    /// Bytes this call has put in. A full bin drops the oldest, and that would be our own first items.
    ours: u64,
}

impl Bins {
    /// A place for an item that an administrator will move. Fails if it can't be recycled.
    fn reserve(&mut self, item: &LocalPath, job: &JobCtl) -> Result<LocalPath> {
        let bin = Bin::of(item)?.filter(|_| !has_odd_name(item));
        let bin = bin.ok_or_else(Error::unsupported)?;
        let size = measure(item, bin.capacity, job.cancel_flag())?.bytes;
        let volume = self.volumes.entry(bin.volume).or_default();
        if volume.folder.is_none() {
            volume.folder = BinFolder::on(&bin.mount);
        }
        let folder = volume.folder.as_ref();
        let folder = folder.ok_or_else(|| Error::other("Its Recycle Bin was never used."))?;
        let holds = match volume.holds {
            Some(holds) => holds,
            None => folder.holds()?,
        };
        // Windows would make room by dropping the oldest items. Nobody does that here.
        if holds.saturating_add(size) > bin.capacity {
            return Err(Error::because(Reason::TooLarge));
        }
        let place = folder.reserve(item, size)?;
        volume.holds = Some(holds + size);
        Ok(place)
    }

    /// Puts one item into its bin. Fails if it can't be recycled.
    fn take(&mut self, item: &LocalPath, job: &JobCtl) -> Result<LocalPath> {
        let folder = item.parent().unwrap_or_else(|| item.clone());
        let bin = match &self.last {
            Some((last, Some(bin))) if *last == folder && !has_odd_name(item) => bin.clone(),
            _ => {
                let bin = Bin::of(item)?;
                self.last = Some((folder, bin.clone()));
                bin.ok_or_else(Error::unsupported)?
            }
        };
        let size = measure(item, bin.capacity, job.cancel_flag())?;
        let volume = self.volumes.entry(bin.volume).or_default();
        if volume.ours.saturating_add(size.bytes) > bin.capacity {
            return Err(Error::because(Reason::TooLarge));
        }
        if volume.folder.is_none() {
            volume.folder = BinFolder::on(&bin.mount);
        }
        let own = volume.folder.as_ref().filter(|_| !size.special);
        let holds = volume.holds.or_else(|| own?.holds().ok());
        let place = match own.zip(holds) {
            Some((folder, holds)) if holds.saturating_add(size.bytes) <= bin.capacity => {
                let place = folder.put(item, size.bytes)?;
                volume.holds = Some(holds + size.bytes);
                place
            }
            // Making the folder and dropping the oldest items is for Windows to do, which it can't with a long path.
            _ if item.utf16_len() >= MAX_PATH as usize => {
                return Err(Error::other("Its path is too long for the Recycle Bin."));
            }
            _ => {
                volume.holds = None;
                let step = || in_apartment(|| recycle_by_shell(item, job));
                step().or_else(|e| match e.kind() {
                    // A folder can't be moved while a preview of ours has something in it open.
                    ErrorKind::AccessDenied | ErrorKind::InUse => {
                        give_way(|was_open| match was_open {
                            true => step().map_err(|_| e),
                            false => Err(e),
                        })
                    }
                    _ => Err(e),
                })?
            }
        };
        volume.ours += size.bytes;
        Ok(place)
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

/// Recycles one item, for which there is room in the bin.
///
/// One in each operation. If Windows finds that one of several can't be recycled, it accuses another one of them, and
/// deletes the first for good.
fn recycle_by_shell(item: &LocalPath, job: &JobCtl) -> Result<LocalPath> {
    // SAFETY: COM is ready on this thread, and all objects stay on it.
    let operation: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }.map_err(error)?;
    // RECYCLEONDELETE replaces ALLOWUNDO since Windows 8. NOCONFIRMATION is needed too: without it a volume that has
    // no bin opens a modal box, SILENT or not. What prevents deleting for good is `PreDeleteItem` below.
    let flags =
        FOF_NOERRORUI | FOF_SILENT | FOF_NOCONFIRMATION | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD;
    let shell_item = shell_item(item)?;
    let sink = Sink(Shared {
        job: std::ptr::from_ref(job),
        // The sink gets paths as the shell writes them.
        item: folded(&path_of(&shell_item).unwrap_or_else(|| item.clone())),
        answer: RefCell::default(),
        refused: Cell::new(false),
    });
    let sink: IFileOperationProgressSink = sink.into();
    // SAFETY: all objects belong to this thread. The sink holds a pointer to `job`, which outlives `PerformOperations`.
    // After `Unadvise` and at the end of this function nobody calls it any more.
    let performed = unsafe {
        operation.SetOperationFlags(flags).map_err(error)?;
        operation
            .DeleteItem(&shell_item, None)
            .map_err(shell_error)?;
        let cookie = operation.Advise(&sink).map_err(error)?;
        let performed = operation.PerformOperations();
        let _ = operation.Unadvise(cookie);
        performed
    };
    let shared = &sink.cast_object_ref::<Sink>().map_err(error)?.0;
    if shared.refused.get() {
        return Err(Error::unsupported().with_text("the bin can't take it"));
    }
    match (shared.answer.take(), performed) {
        (Some(answer), _) => answer,
        (None, Err(e)) => Err(shell_error(e)),
        (None, Ok(())) => Err(Error::other("Windows didn't say what became of it")),
    }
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
    drop_record(bin);
    Ok(())
}

/// Deletes what the bin has written down about an item. `$R…` is the item and `$I…` says where it came from. Without the
/// item it would stay in the bin as a dead entry.
fn drop_record(bin: &LocalPath) {
    if let (Some(folder), Some(name)) = (bin.parent(), bin.file_name())
        && let Some(rest) = name.as_bytes().strip_prefix(b"$R")
        && let Some(name) = Name::from_wtf8(&[b"$I", rest].concat())
        && let Some(record) = folder.join(&name)
        && let Err(e) = file_ops::delete(&record, true)
    {
        log::warn!("the bin keeps a dead entry: {e}");
    }
}

struct Shared {
    job: *const JobCtl,
    /// Its path as the shell writes it, [`folded`].
    item: String,
    answer: RefCell<Option<Result<LocalPath>>>,
    /// It would have been deleted for good.
    refused: Cell<bool>,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Shared);

impl Sink {
    fn job(&self) -> &JobCtl {
        // SAFETY: see where the sink is made. The shell calls us on our own thread, inside `PerformOperations`.
        unsafe { &*self.0.job }
    }

    /// Whether this is what was to be recycled, and not something in it.
    fn is_it(&self, item: Ref<IShellItem>) -> bool {
        let path = item.as_ref().and_then(path_of);
        path.is_some_and(|path| folded(&path) == self.0.item)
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

    /// The guard. Without the flag, the shell is about to delete for good: there is no bin on this volume, or it is
    /// switched off.
    ///
    /// The flag alone proves nothing: files that are too large have it as well. So they never get here (see [`Bins`]).
    /// And the first refusal is final, because the shell tries again, then with the flag, and deletes for good.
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
        if !self.is_it(item) || self.0.refused.get() && result.is_err() {
            return Ok(());
        }
        // On success, `new` is the item in the bin.
        let answer = match (result.ok(), new.as_ref().and_then(path_of)) {
            (Err(e), _) => Err(shell_error(e)),
            (Ok(()), Some(new)) => Ok(new),
            (Ok(()), None) => {
                log::error!("Windows has deleted something for good instead of recycling it");
                Err(Error::other("Windows didn't say where it went"))
            }
        };
        self.0.answer.replace(Some(answer));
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
///
/// One no is the answer for everything that isn't done yet: see [`Refusal`]. So is a prompt that nobody answers for two
/// minutes.
///
/// Windows can leave out a task and say of the whole that it went well, after a prompt without an answer, with a file in
/// use or on a full disk. So only what it says about each task counts, and whatever it says nothing about has not been
/// done.
pub fn as_administrator(owner: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
    // The engine refuses these before. An administrator could empty a whole drive, so nobody is asked for one.
    if tasks.iter().any(AdminTask::takes_whole_drive) {
        return Ok(vec![Err(Error::unsupported()); tasks.len()]);
    }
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
        // One for all: what an administrator does for the second task Windows tells the sink of the first one.
        let sink = ComObject::new(TaskSink::default());
        let hears: IFileOperationProgressSink = sink.to_interface();
        let queued: Vec<Result<String>> = tasks
            .iter()
            .map(|task| queue(&operation, task, &hears))
            .collect();
        // SAFETY: as above.
        let performed = unsafe { operation.PerformOperations() };
        // SAFETY: as above.
        let aborted = unsafe { operation.GetAnyOperationsAborted() }.is_ok_and(|a| a.as_bool());
        log::debug!("as administrator: {performed:?}, aborted: {aborted}");
        let whole = match performed {
            Err(e) => Some(shell_error(e)),
            Ok(()) if aborted => Some(Error::cancelled()),
            Ok(()) => None,
        };
        let mut results: Vec<Result<()>> = tasks
            .iter()
            .zip(queued)
            .map(|(task, item)| {
                sink.outcome(&item?, whole.as_ref())?;
                is_done(task)
            })
            .collect();
        for (task, result) in tasks.iter().zip(&results) {
            if let Err(e) = result {
                log::info!("not done as administrator: {task:?}: {e}");
            }
        }
        let refused = |result: &Result<()>| result.as_ref().is_err_and(Error::is_cancelled);
        if results.iter().any(refused) {
            if results.iter().all(Result::is_err) {
                return Err(Error::cancelled());
            }
            // The prompt ran out, or somebody said no to a second one. What was done before that is done.
            for result in results.iter_mut().filter(|result| refused(result)) {
                *result = Err(ErrorKind::AccessDenied.into());
            }
        }
        Ok(results)
    })
}

/// Looks whether it is there, or gone. `None` if that can't be seen, for example without the rights for the folder.
fn is_there(path: &LocalPath) -> Option<bool> {
    match fs::symlink_metadata(path.to_path_buf()).map_err(Error::from) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// A look at the disk after Windows has said that it did a task. People delete their originals because we say so.
fn is_done(task: &AdminTask) -> Result<()> {
    let (gone, made) = match task {
        AdminTask::Copy { into, name, .. }
        | AdminTask::NewFolder { into, name }
        | AdminTask::NewFile { into, name } => (None, into.join(name)),
        AdminTask::Move {
            from, into, name, ..
        } => {
            let to = into.join(name);
            // `a.txt` renamed to `A.txt` is still there under its old name.
            let same = to.as_ref().is_some_and(|to| folded(to) == folded(from));
            ((!same).then_some(from), to)
        }
        AdminTask::Delete(path) => (Some(path), None),
    };
    let missing = made.is_some_and(|made| is_there(&made) == Some(false));
    if missing || gone.is_some_and(|gone| is_there(gone) == Some(true)) {
        log::warn!("Windows says it is done, and it is not: {task:?}");
        return Err(ErrorKind::AccessDenied.into());
    }
    Ok(())
}

/// Hears from Windows what becomes of the tasks: its last word on each item, and on the things in it, by path as
/// [`folded`] makes it. The first word is often that an administrator is needed, before Windows asks for one.
#[implement(IFileOperationProgressSink)]
#[derive(Default)]
struct TaskSink {
    told: Mutex<HashMap<String, Result<()>>>,
    refusal: Mutex<Refusal>,
}

impl TaskSink {
    /// Windows begins with an item. An error calls off this one and all that are left.
    fn begin(&self, item: Ref<IShellItem>) -> Answer {
        let item = item.as_ref().and_then(path_of);
        let item = item.as_ref().map(folded).unwrap_or_default();
        if self.refusal.lock().begins(&item, Instant::now()) {
            log::debug!("as administrator: somebody said no, before {item}");
            return Err(COPYENGINE_E_USER_CANCELLED.into());
        }
        Ok(())
    }

    fn hear(&self, what: &str, item: Option<LocalPath>, result: HRESULT) {
        let item = item.as_ref().map(folded).unwrap_or_default();
        log::debug!("as administrator: {what} {item}: {:#010x}", result.0);
        if result == COPYENGINE_E_REQUIRES_ELEVATION {
            self.refusal.lock().is_locked(&item, Instant::now());
        } else {
            self.refusal.lock().is_over();
        }
        self.told.lock().insert(item, verdict(what, result));
    }

    /// `whole` is what is wrong with the operation as a whole. That is no news for a task that was done before.
    fn outcome(&self, item: &str, whole: Option<&Error>) -> Result<()> {
        let told = self.told.lock();
        // Windows says of a folder that it was done also if something in it was not.
        let is_part = |path: &str| {
            let rest = path.strip_prefix(item);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
        };
        let failed = told.iter().filter(|(path, _)| is_part(path));
        let failed = failed.filter_map(|(_, result)| result.as_ref().err());
        // Said no in the middle of a folder: that is not what is wrong with the folder.
        if let Some(e) = failed.max_by_key(|e| !e.is_cancelled()) {
            return Err(e.clone());
        }
        match (told.get(item), whole) {
            (Some(_), _) => Ok(()),
            (None, Some(e)) => Err(e.clone()),
            (None, None) => Err(ErrorKind::AccessDenied.into()),
        }
    }
}

/// Some of the codes for success say that nothing was done.
fn verdict(what: &str, result: HRESULT) -> Result<()> {
    match result {
        // The only word on a folder whose content goes piece by piece, and it comes before that. Whether the folder is
        // gone in the end, [`is_done`] sees on the disk.
        COPYENGINE_S_NOT_HANDLED if matches!(what, "delete" | "move") => Ok(()),
        COPYENGINE_S_USER_IGNORED
        | COPYENGINE_S_NOT_HANDLED
        | COPYENGINE_S_USER_RETRY
        | COPYENGINE_S_PENDING => {
            Err(Error::new(ErrorKind::AccessDenied).with_code(result.0 as u32))
        }
        _ => result.ok().map_err(shell_error),
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for TaskSink_Impl {
    fn StartOperations(&self) -> Answer {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Answer {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, item: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        self.begin(item)
    }
    fn PostRenameItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: &PCWSTR,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        self.hear("rename", item.as_ref().and_then(path_of), result);
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, item: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        self.begin(item)
    }
    fn PostMoveItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        self.hear("move", item.as_ref().and_then(path_of), result);
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, item: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        self.begin(item)
    }
    fn PostCopyItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        self.hear("copy", item.as_ref().and_then(path_of), result);
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, item: Ref<IShellItem>) -> Answer {
        self.begin(item)
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        item: Ref<IShellItem>,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        self.hear("delete", item.as_ref().and_then(path_of), result);
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Answer {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        folder: Ref<IShellItem>,
        new: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        result: HRESULT,
        _: Ref<IShellItem>,
    ) -> Answer {
        // SAFETY: Windows passes a text that ends with a zero, if any.
        let new = (!new.is_null()).then(|| Name::from_utf16(unsafe { new.as_wide() }));
        let folder = folder.as_ref().and_then(path_of);
        let new = folder.zip(new).and_then(|(folder, new)| folder.join(&new));
        self.hear("new", new, result);
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Answer {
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

/// Adds a task to the operation. The answer is what [`TaskSink`] will hear about it under.
fn queue(
    operation: &IFileOperation,
    task: &AdminTask,
    hears: &IFileOperationProgressSink,
) -> Result<String> {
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
    let (AdminTask::Copy { from: at, .. }
    | AdminTask::Move { from: at, .. }
    | AdminTask::Delete(at)
    | AdminTask::NewFolder { into: at, .. }
    | AdminTask::NewFile { into: at, .. }) = task;
    let item = shell_item(at)?;
    // The sink gets paths as the shell writes them.
    let known_as = path_of(&item).unwrap_or_else(|| at.clone());
    let known_as = match task {
        AdminTask::NewFolder { name, .. } | AdminTask::NewFile { name, .. } => known_as.join(name),
        _ => Some(known_as),
    };
    // SAFETY: the texts end with a zero and are copied during the call, and all objects belong to this thread.
    unsafe {
        match task {
            AdminTask::Copy { into, name, .. } => {
                operation.CopyItem(&item, &shell_item(into)?, pcwstr(&wide(name)), hears)
            }
            AdminTask::Move { into, name, .. } => {
                operation.MoveItem(&item, &shell_item(into)?, pcwstr(&wide(name)), hears)
            }
            AdminTask::Delete(_) => operation.DeleteItem(&item, hears),
            AdminTask::NewFolder { name, .. } => operation.NewItem(
                &item,
                FILE_ATTRIBUTE_DIRECTORY.0,
                pcwstr(&wide(name)),
                PCWSTR::null(),
                hears,
            ),
            AdminTask::NewFile { name, .. } => operation.NewItem(
                &item,
                FILE_ATTRIBUTE_NORMAL.0,
                pcwstr(&wide(name)),
                PCWSTR::null(),
                hears,
            ),
        }
    }
    .map_err(shell_error)?;
    Ok(known_as.as_ref().map(folded).unwrap_or_default())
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

    /// Why Windows never sees what is too large: it says that it will recycle that, and deletes it for good.
    #[test]
    fn the_shell_would_delete_it() {
        let folder = tempfile::tempdir().unwrap();
        let (paths, left) = files(&folder);
        let shell = |item| in_apartment(|| recycle_by_shell(item, &JobCtl::new()));
        let answer = shell(&paths[2]);
        assert!(answer.is_err());
        assert_eq!(left(), ["1", "2", "4"], "it works now: {answer:?}");

        let bin = shell(&paths[0]).unwrap();
        assert_eq!(left(), ["2", "4"]);
        restore(&Recycled {
            from: paths[0].clone(),
            result: Ok(bin),
        })
        .unwrap();
        assert_eq!(fs::read_to_string(folder.path().join("1")).unwrap(), "1");
    }

    /// Both ways into the bin leave the same behind there.
    #[test]
    fn our_records_are_like_those_of_the_shell() {
        let folder = tempfile::tempdir().unwrap();
        let items = ["ours.tar.gz", "theirs.tar.gz"].map(|name| {
            let path = folder.path().join(name);
            fs::write(&path, "12345").unwrap();
            LocalPath::from_path(&path).unwrap()
        });
        let job = JobCtl::new();
        let ours = Bins::default().take(&items[0], &job).unwrap();
        let theirs = in_apartment(|| recycle_by_shell(&items[1], &job)).unwrap();
        assert_eq!(ours.parent(), theirs.parent());
        let look = |bin: &LocalPath| {
            let name = bin.file_name().unwrap().display().into_owned();
            let record = bin
                .parent()
                .unwrap()
                .join(&super::name(&name.replacen("$R", "$I", 1)));
            let bytes = fs::read(record.unwrap().to_path_buf()).unwrap();
            let number = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            let units: Vec<_> = bytes[28..]
                .chunks(2)
                .map(|two| u16::from_le_bytes([two[0], two[1]]))
                .collect();
            let shape = (name.len(), name[8..].to_owned());
            let length = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
            assert_eq!((units.len(), units.last()), (length, Some(&0)));
            let path = String::from_utf16(&units[..length - 1]).unwrap();
            (shape, number(0), number(8), number(16), path)
        };
        let (ours_is, theirs_is) = (look(&ours), look(&theirs));
        assert_eq!(
            (&ours_is.0, ours_is.1, ours_is.2),
            (&theirs_is.0, theirs_is.1, theirs_is.2)
        );
        assert!(
            theirs_is.3.abs_diff(ours_is.3) < 60 * 10_000_000,
            "a minute"
        );
        assert_eq!(ours_is.4, items[0].display());
        assert_eq!(theirs_is.4, items[1].display());
        let back: Vec<_> = items
            .iter()
            .zip([ours, theirs])
            .map(|(from, bin)| Recycled {
                from: from.clone(),
                result: Ok(bin),
            })
            .collect();
        let restored = WindowsRecycleBin.restore(&back).unwrap();
        assert!(restored.iter().all(|r| r.is_ok()), "{restored:?}");
    }

    #[test]
    fn a_folder_goes_in_one_step() {
        let folder = tempfile::tempdir().unwrap();
        let tree = folder.path().join("tree");
        fs::create_dir_all(tree.join("deep")).unwrap();
        fs::write(tree.join(r"deep\a.txt"), "a").unwrap();
        let from = LocalPath::from_path(&tree).unwrap();
        let bin = WindowsRecycleBin;
        // Nobody can move a folder while something in it is open.
        let open = File::open(tree.join(r"deep\a.txt")).unwrap();
        let refused = bin
            .recycle(std::slice::from_ref(&from), &JobCtl::new())
            .unwrap();
        assert_eq!(
            refused[0].result.as_ref().unwrap_err().kind(),
            ErrorKind::InUse
        );
        assert!(tree.join(r"deep\a.txt").exists());
        drop(open);
        let done = bin
            .recycle(std::slice::from_ref(&from), &JobCtl::new())
            .unwrap();
        assert!(!tree.exists());
        // What is in the bin already is not recycled again.
        let there = done[0].result.clone().unwrap();
        assert_eq!(bin.can_recycle(&there).unwrap(), Recyclable::NoBin);
        assert!(bin.restore(&done).unwrap()[0].is_ok());
        assert_eq!(fs::read_to_string(tree.join(r"deep\a.txt")).unwrap(), "a");
    }

    /// Windows marks a folder like this when it has an icon or a name of its own, and wants to be asked about it.
    #[test]
    fn a_folder_with_a_meaning_goes_and_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        for attributes in ["+R", "+S", "+H"] {
            let tree = folder.path().join("special");
            fs::create_dir_all(&tree).unwrap();
            fs::write(tree.join("desktop.ini"), "[.ShellClassInfo]").unwrap();
            let marked = std::process::Command::new("attrib")
                .arg(attributes)
                .arg(&tree)
                .status();
            assert!(marked.unwrap().success());
            let from = LocalPath::from_path(&tree).unwrap();
            let disk = crate::win::disk::LocalBackend::new(from.root());
            let look = || disk.stat(&Location::Local(from.clone())).map(|e| e.attrs);
            let before = look().unwrap();
            let bin = WindowsRecycleBin;
            let done = bin
                .recycle(std::slice::from_ref(&from), &JobCtl::new())
                .unwrap();
            assert!(done[0].result.is_ok() && !tree.exists(), "{done:?}");
            assert!(bin.restore(&done).unwrap()[0].is_ok());
            assert_eq!(look().unwrap(), before);
            assert!(tree.join("desktop.ini").exists());
            fs::remove_file(tree.join("desktop.ini")).unwrap();
            file_ops::delete(&from, true).unwrap();
        }
    }

    #[test]
    fn measuring_ends_with_the_job() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("in")).unwrap();
        let path = LocalPath::from_path(folder.path()).unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let measured = measure(&path, u64::MAX, &cancel);
        assert!(measured.is_err_and(|e| e.is_cancelled()));
    }

    #[test]
    fn a_long_path_goes_in_and_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let mut deep = LocalPath::from_path(folder.path()).unwrap();
        while deep.utf16_len() < 320 {
            deep = deep.join("a folder with a rather long name").unwrap();
        }
        fs::create_dir_all(deep.to_path_buf()).unwrap();
        let file = deep.join("report.txt").unwrap();
        fs::write(file.to_path_buf(), "long").unwrap();
        let bin = WindowsRecycleBin;
        assert_eq!(bin.can_recycle(&file).unwrap(), Recyclable::Yes);
        // The folder and its file, one after the other.
        for item in [&file, &deep] {
            let done = bin.recycle(std::slice::from_ref(item), &JobCtl::new());
            let done = done.unwrap();
            assert!(done[0].result.is_ok(), "{done:?}");
            assert!(fs::symlink_metadata(item.to_path_buf()).is_err());
            assert!(bin.restore(&done).unwrap()[0].is_ok());
        }
        assert_eq!(fs::read_to_string(file.to_path_buf()).unwrap(), "long");
        // Explorer couldn't open these, not even in the bin.
        let odd = LocalPath::parse(r"\\?\C:\Windows\notes.").unwrap();
        assert_eq!(bin.can_recycle(&odd).unwrap(), Recyclable::NoBin);
    }

    #[test]
    fn only_what_windows_says_was_done_is_done() {
        let told = |words: &[(&str, HRESULT)]| {
            let words = words.iter();
            let words = words.map(|(path, code)| (path.to_string(), verdict("copy", *code)));
            TaskSink {
                told: Mutex::new(words.collect()),
                ..TaskSink::default()
            }
        };
        let (taken, no) = (
            COPYENGINE_E_SHARING_VIOLATION_SRC,
            COPYENGINE_E_USER_CANCELLED,
        );
        let kind = |sink: &TaskSink, item, whole| sink.outcome(item, whole).map_err(|e| e.kind());
        let stopped = Error::cancelled();
        let sink = told(&[("A", S_OK), ("AB", taken), ("C", no)]);
        assert_eq!(kind(&sink, "A", None), Ok(()));
        // A later task was refused.
        assert_eq!(kind(&sink, "A", Some(&stopped)), Ok(()));
        assert_eq!(kind(&sink, "C", None), Err(ErrorKind::Cancelled));
        // Windows has said nothing about it, and that the whole went well.
        assert_eq!(kind(&sink, "D", None), Err(ErrorKind::AccessDenied));
        assert_eq!(kind(&sink, "D", Some(&stopped)), Err(ErrorKind::Cancelled));
        // A folder that is there, without one of its files.
        let sink = told(&[("F", S_OK), (r"F\1", S_OK), (r"F\2", taken), (r"F\3", no)]);
        assert_eq!(kind(&sink, "F", None), Err(ErrorKind::InUse));
        let fine = |what, code| verdict(what, code).is_ok();
        assert!(fine("copy", S_OK) && fine("move", COPYENGINE_S_DONT_PROCESS_CHILDREN));
        assert!(!fine("copy", COPYENGINE_S_USER_IGNORED) && !fine("move", taken));
        assert!(
            fine("delete", COPYENGINE_S_NOT_HANDLED) && !fine("copy", COPYENGINE_S_NOT_HANDLED)
        );
    }

    #[test]
    fn a_look_at_the_disk_afterwards() {
        let folder = tempfile::tempdir().unwrap();
        let into = LocalPath::from_path(folder.path()).unwrap();
        fs::write(folder.path().join("a.txt"), "a").unwrap();
        fs::write(folder.path().join("b.txt"), "b").unwrap();
        let at = |file: &str| into.join(file).unwrap();
        let copy = |to: &str| AdminTask::Copy {
            from: at("a.txt"),
            into: into.clone(),
            name: name(to),
            replace: false,
        };
        let move_to = |from: &str, to: &str| AdminTask::Move {
            from: at(from),
            into: into.clone(),
            name: name(to),
            replace: false,
        };
        assert!(is_done(&copy("b.txt")).is_ok());
        assert!(is_done(&copy("c.txt")).is_err());
        assert!(is_done(&move_to("gone.txt", "b.txt")).is_ok());
        assert!(is_done(&move_to("a.txt", "A.TXT")).is_ok(), "renamed");
        assert!(is_done(&move_to("a.txt", "b.txt")).is_err(), "still there");
        assert!(is_done(&move_to("gone.txt", "c.txt")).is_err());
        assert!(is_done(&AdminTask::Delete(at("gone.txt"))).is_ok());
        assert!(is_done(&AdminTask::Delete(at("a.txt"))).is_err());
    }

    #[test]
    fn no_bin_on_a_share() {
        let share = LocalPath::parse(r"\\localhost\C$\Users").unwrap();
        assert_eq!(
            WindowsRecycleBin.can_recycle(&share).unwrap(),
            Recyclable::NoBin
        );
    }

    /// Asking for the volume of such a folder fails, and the shell would delete for good.
    #[test]
    fn no_bin_on_a_letter_that_stands_for_a_folder() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.txt"), "a").unwrap();
        let free = ('G'..='Y').rev().find(|&letter| {
            let root = LocalPath::parse(&format!(r"{letter}:\")).unwrap();
            places::drive_kind(&root) == DriveKind::Unknown
        });
        let letter = format!("{}:", free.unwrap());
        let subst = |what: &std::ffi::OsStr| {
            let mut command = std::process::Command::new("subst");
            assert!(command.arg(&letter).arg(what).status().unwrap().success());
        };
        subst(folder.path().as_os_str());
        let file = LocalPath::parse(&format!(r"{letter}\a.txt")).unwrap();
        let answer = WindowsRecycleBin.can_recycle(&file);
        let recycled = WindowsRecycleBin.recycle(&[file], &JobCtl::new());
        subst("/d".as_ref());
        assert_eq!(answer.unwrap(), Recyclable::NoBin);
        let refused = recycled.unwrap().remove(0).result.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Unsupported);
        assert!(folder.path().join("a.txt").exists());
    }

    #[test]
    fn how_much_a_bin_takes() {
        const GB: u64 = 1 << 30;
        assert_eq!(default_capacity(20 * GB), 2 * GB);
        assert_eq!(default_capacity(1000 * GB), 52 * GB);
    }
}
