//! Watching a folder with `ReadDirectoryChangesW` (windows-shell.md, section 12).
//!
//! Creating 10,000 files makes 30,000 events, and asking for each as it comes means waking up 30,000 times. So after
//! the first one the thread sleeps for 50 ms and then asks again. In the meantime Windows collects what happens in a
//! buffer of its own, as large as ours, and hands everything over at once. If that buffer runs over, Windows says so and
//! the folder has to be read again, which is cheaper than going through that many changes anyway.

use std::{
    mem::take,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    slice,
    sync::{Arc, Weak},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use bex_core::{
    entry::Time,
    error::{Error, Result},
    name::{Name, NameRef},
    path::LocalPath,
};
use parking_lot::{Condvar, Mutex};
use windows::Win32::{
    Foundation::{ERROR_NOTIFY_ENUM_DIR, HANDLE, WAIT_OBJECT_0},
    Storage::FileSystem::*,
    System::{
        IO::{CancelIoEx, CancelSynchronousIo, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    },
};

use super::{
    error,
    events::{self, Ejection},
    network, pcwstr,
    places::drive_kind,
};
use crate::{
    DriveKind, Registration, WatchEvent, Watcher,
    notices::{Action, Collector, looks_short, parse},
};

/// Time between two reports, at first and at most.
const PAUSE: Duration = Duration::from_millis(50);
const LONGEST_PAUSE: Duration = Duration::from_millis(500);

/// So many reports in a row come every 50 ms. After that something larger is going on, and they get rarer.
const QUICK_REPORTS: u32 = 4;

/// The most a share accepts. Holds about 1,000 changes, and the model reads the folder again from 500 on.
const BUFFER: usize = 64 * 1024;

/// By how much the clocks of a server and this PC may differ. More than this, and Windows can't sign in to it.
const CLOCKS_DIFFER: Duration = Duration::from_secs(5 * 60);

/// The clock for file dates ticks this often.
const TICK: Duration = Duration::from_millis(16);

/// How long Windows' answer about an ejection waits for us to let go of the folder. It takes microseconds, unless a
/// callback is slow.
const LET_GO: Duration = Duration::from_secs(3);

/// One thread per folder. A share that hangs then holds up nobody else.
#[derive(Default)]
pub struct WindowsWatcher(Mutex<Vec<Weak<Control>>>);

impl Watcher for WindowsWatcher {
    fn watch(
        &self,
        folder: &LocalPath,
        on_event: Box<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<Registration> {
        let control = Arc::new(Control {
            wake: event(false).map_err(error)?,
            orders: Mutex::default(),
            changed: Condvar::new(),
        });
        let watch = Watch {
            folder: folder.clone(),
            is_remote: false,
            since: Time::now(),
            control: control.clone(),
            on_event,
        };
        let builder = thread::Builder::new().name("bex-watch".into());
        let thread = builder.stack_size(256 * 1024).spawn(move || watch.run())?;
        let mut all = self.0.lock();
        all.retain(|control| control.strong_count() > 0);
        all.push(Arc::downgrade(&control));
        drop(all);
        Ok(Registration::new(move || control.stop(thread)))
    }

    fn check(&self) {
        for control in self.0.lock().iter().filter_map(Weak::upgrade) {
            control.orders.lock().check = true;
            control.wake();
        }
    }
}

fn event(manual_reset: bool) -> windows::core::Result<OwnedHandle> {
    // SAFETY: a new handle that nobody else has.
    unsafe {
        let event = CreateEventW(None, manual_reset, false, None)?;
        Ok(OwnedHandle::from_raw_handle(event.0))
    }
}

fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

/// What others want the thread to do.
struct Control {
    /// Set when there is a new order.
    wake: OwnedHandle,
    orders: Mutex<Orders>,
    /// Tells that `asking` or `is_open` has changed, or that it is over.
    changed: Condvar,
}

#[derive(Default)]
struct Orders {
    stop: bool,
    /// See whether the folder has changed without a word.
    check: bool,
    ejection: Option<Ejection>,
    /// The thread is in a call that may take a minute, if a server is gone, or about to begin one.
    asking: bool,
    is_open: bool,
}

impl Control {
    /// The thread ends soon. Doesn't wait for it, since this runs on the main thread.
    fn stop(self: Arc<Self>, thread: JoinHandle<()>) {
        let mut orders = self.orders.lock();
        orders.stop = true;
        let asking = orders.asking;
        drop(orders);
        self.wake();
        self.changed.notify_all();
        if asking {
            let builder = thread::Builder::new().name("bex-watch-stop".into());
            let cancel = move || self.cancel(&thread);
            if let Err(e) = builder.stack_size(64 * 1024).spawn(cancel) {
                log::warn!("a folder that doesn't answer keeps its thread until it does: {e}");
            }
        }
    }

    /// Gets the thread out of a call to a server that doesn't answer. Once isn't enough: the call may be about to begin,
    /// and opening a folder on a share asks more than one part of Windows, one after the other.
    fn cancel(&self, thread: &JoinHandle<()>) {
        let mut pause = Duration::from_millis(2);
        let mut orders = self.orders.lock();
        while orders.asking {
            // SAFETY: the thread's handle is valid as long as the `JoinHandle`. While `asking` is set the thread is in
            // nothing but a call that may be given up.
            let _ = unsafe { CancelSynchronousIo(HANDLE(thread.as_raw_handle())) };
            self.changed.wait_for(&mut orders, pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    /// Makes a call that a server may leave without an answer, so that `stop` can end it. `None` if it shouldn't begin.
    fn ask<T>(&self, call: impl FnOnce() -> T) -> Option<T> {
        let mut orders = self.orders.lock();
        if orders.stop {
            return None;
        }
        orders.asking = true;
        drop(orders);
        let answer = call();
        self.orders.lock().asking = false;
        self.changed.notify_all();
        Some(answer)
    }

    fn set_open(&self, is_open: bool) {
        self.orders.lock().is_open = is_open;
        self.changed.notify_all();
    }

    fn wake(&self) {
        // SAFETY: the event lives as long as we do.
        let _ = unsafe { SetEvent(handle(&self.wake)) };
    }

    /// On `bex-events`. When asked to let go, returns only once that is done.
    fn eject(&self, what: Ejection) {
        let mut orders = self.orders.lock();
        orders.ejection = Some(what);
        self.wake();
        if what == Ejection::Asked {
            let until = Instant::now() + LET_GO;
            while orders.is_open && !orders.stop {
                if self.changed.wait_until(&mut orders, until).timed_out() {
                    log::warn!(
                        "a watched folder isn't closed in time, so its drive can't be ejected"
                    );
                    break;
                }
            }
        }
    }

    /// Waits for an order, or for `other` to be set.
    fn wait(&self, other: Option<&OwnedHandle>, for_at_most: Option<Duration>) -> Woken {
        let handles = [handle(&self.wake), other.map(handle).unwrap_or_default()];
        let handles = &handles[..1 + other.is_some() as usize];
        let time = for_at_most.map_or(INFINITE, |time| time.as_millis() as u32);
        // SAFETY: both handles are open.
        let woken = unsafe { WaitForMultipleObjects(handles, false, time) };
        if woken == WAIT_OBJECT_0 {
            Woken::Order
        } else if woken.0 == WAIT_OBJECT_0.0 + 1 {
            Woken::Other
        } else {
            Woken::Time
        }
    }
}

#[derive(PartialEq, Eq)]
enum Woken {
    Order,
    Other,
    Time,
}

/// Why watching ended.
enum End {
    /// Nobody wants to know any more.
    Stopped,
    /// It isn't possible any more.
    Gone,
    /// The drive may be ejected if we let go.
    LetGo,
}

struct Watch {
    folder: LocalPath,
    /// On a server, which may accept to be asked for changes and then never tell any.
    is_remote: bool,
    /// When watching was asked for.
    since: Time,
    control: Arc<Control>,
    on_event: Box<dyn Fn(WatchEvent) + Send + Sync>,
}

impl Watch {
    fn run(mut self) {
        let mut again = false;
        loop {
            // Not in `open`, which can be interrupted: reading the folder may wait for the same connection.
            let reached = network::connect_drive_of(&self.folder);
            // Only now is a drive sure to be there that Windows had not connected.
            self.is_remote = drive_kind(&self.folder.root()) == DriveKind::Network;
            let end = match reached.and_then(|()| self.open()) {
                Ok(folder) => {
                    let ejection = self.on_ejection(&folder);
                    let end = self.watch(folder, again); // and closes it
                    self.control.set_open(false);
                    if matches!(end, End::LetGo) && self.stays() {
                        drop(ejection);
                        again = true;
                        continue;
                    }
                    end
                }
                Err(e) => {
                    log::debug!("can't watch {}: {e}", self.folder);
                    End::Gone
                }
            };
            if !matches!(end, End::Stopped) && !self.control.orders.lock().stop {
                (self.on_event)(WatchEvent::Gone);
            }
            return;
        }
    }

    fn open(&self) -> Result<Folder> {
        let path = self.folder.to_win32();
        // SAFETY: the path ends with a zero, and the handle is new.
        let open = || unsafe {
            CreateFileW(
                pcwstr(&path),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
            .map(|handle| OwnedHandle::from_raw_handle(handle.0))
        };
        let handle = self.control.ask(open).ok_or_else(Error::cancelled)?;
        let handle = handle.map_err(error)?;
        self.control.set_open(true);
        Ok(Folder {
            handle,
            done: event(true).map_err(error)?,
            buffer: vec![0; BUFFER / size_of::<u64>()],
            overlapped: Box::default(),
            is_reading: false,
        })
    }

    fn on_ejection(&self, folder: &Folder) -> Option<Registration> {
        if self.is_remote {
            return None;
        }
        let control = Arc::downgrade(&self.control);
        let call = move |what| {
            if let Some(control) = control.upgrade() {
                control.eject(what);
            }
        };
        let registered = events::on_ejection(handle(&folder.handle), Arc::new(call));
        registered
            .inspect_err(|e| log::debug!("{} can't be ejected while it is open: {e}", self.folder))
            .ok()
    }

    /// After letting go: whether the drive stays. Waits for the decision.
    fn stays(&self) -> bool {
        loop {
            let mut orders = self.control.orders.lock();
            match orders.ejection {
                _ if orders.stop => return false,
                Some(Ejection::Done) => return false,
                Some(Ejection::CalledOff) => {
                    orders.ejection = None;
                    return true;
                }
                Some(Ejection::Asked) | None => {}
            }
            drop(orders);
            self.control.wait(None, None);
        }
    }

    /// Reports until there is a reason to stop.
    fn watch(&self, mut folder: Folder, again: bool) -> End {
        let mut collector = Collector::default();
        if let Err(e) = folder.read() {
            log::debug!("can't watch {}: {}", self.folder, error(e));
            return End::Gone;
        }
        // From here on nothing is missed. What happened while this thread was starting may be, and shows in the
        // folder's own date, by the clock of the server if there is one. Asking for that costs next to nothing.
        let mut known = self.date(&folder);
        let clocks_differ = if self.is_remote { CLOCKS_DIFFER } else { TICK };
        if again || known.is_none_or(|date| self.since.since(date) < clocks_differ) {
            collector.lost();
        }
        // How many reports there were without a break, and when the next event would be one more in the row.
        let (mut in_a_row, mut row_ends) = (0u32, Instant::now());
        loop {
            if collector.is_empty() && self.has_changed(&folder, &mut known) {
                collector.lost();
            }
            if collector.is_empty() {
                if self.control.wait(Some(&folder.done), None) == Woken::Order {
                    if let Some(end) = self.order() {
                        return end;
                    }
                    continue;
                }
                in_a_row = if Instant::now() < row_ends {
                    in_a_row + 1
                } else {
                    0
                };
                if let Err(end) = self.collect(&mut folder, &mut collector) {
                    return end;
                }
            }
            let slower = in_a_row.saturating_sub(QUICK_REPORTS - 1).min(8);
            let pause = (PAUSE * (1 << slower)).min(LONGEST_PAUSE);
            let waited_for_name = collector.is_waiting();
            if self.control.wait(None, Some(pause)) == Woken::Order
                && let Some(end) = self.order()
            {
                return end;
            }
            if let Err(end) = self.collect(&mut folder, &mut collector) {
                return end;
            }
            if waited_for_name && collector.is_waiting() {
                collector.stop_waiting();
            }
            let notices = collector.take();
            if !notices.is_empty() {
                (self.on_event)(WatchEvent::Changed(notices));
                // This is no news for the next check. From a server it may be: it can tell of some changes and not of
                // others.
                if !self.is_remote {
                    known = self.date(&folder);
                }
            }
            row_ends = Instant::now() + pause + PAUSE;
        }
    }

    /// What to do after having been woken.
    fn order(&self) -> Option<End> {
        let orders = self.control.orders.lock();
        if orders.stop {
            Some(End::Stopped)
        } else if orders.ejection.is_some() {
            Some(End::LetGo)
        } else {
            None
        }
    }

    /// If a check was asked for: whether the folder's date is another one than at the last look.
    ///
    /// Not only for network drives: virtual ones can say that they are fixed disks and still tell nothing.
    fn has_changed(&self, folder: &Folder, known: &mut Option<Time>) -> bool {
        if !take(&mut self.control.orders.lock().check) {
            return false;
        }
        let date = self.date(folder);
        if date.is_none() || date == *known {
            return false;
        }
        log::debug!("{} has changed since the last look", self.folder);
        *known = date;
        true
    }

    /// When something was last added, removed or renamed. `None` if there is no telling.
    fn date(&self, folder: &Folder) -> Option<Time> {
        self.control.ask(|| folder.date()).flatten()
    }

    /// Takes over everything that Windows has collected, and leaves it collecting.
    fn collect(&self, folder: &mut Folder, collector: &mut Collector) -> Result<(), End> {
        // Usually twice: what woke us, and what came since. The limit is for a folder that never rests.
        for _ in 0..4 {
            match folder.take() {
                None => return Ok(()),
                Some(Ok(bytes)) => self.sort_out(bytes, collector),
                Some(Err(e)) if e.code() == ERROR_NOTIFY_ENUM_DIR.to_hresult() => collector.lost(),
                Some(Err(e)) => {
                    log::debug!("{} can't be watched any more: {}", self.folder, error(e));
                    return Err(End::Gone);
                }
            }
            folder.read().map_err(|e| {
                log::debug!("{} can't be watched any more: {}", self.folder, error(e));
                End::Gone
            })?;
        }
        Ok(())
    }

    fn sort_out(&self, bytes: &[u8], collector: &mut Collector) {
        if bytes.is_empty() {
            return collector.lost(); // more than the buffer could hold
        }
        let whole = parse(bytes, |action, units| {
            let name = Name::from_utf16(units);
            if !looks_short(units) || self.is_long(name.as_ref()) {
                collector.add(action, name);
            } else {
                // The list knows the item by its other name, and there is no telling which once it is gone.
                collector.lost();
            }
        });
        if whole.is_none() {
            log::warn!("Windows reported changes in a way we don't understand");
            collector.lost();
        }
    }

    /// Whether a name such as `NOTES~1.TXT` is what the item is really called.
    fn is_long(&self, name: NameRef<'_>) -> bool {
        let Some(path) = self.folder.join(name) else {
            return false;
        };
        let mut long = [0; 1024];
        // SAFETY: the path ends with a zero, and the buffer comes with its length.
        let ask = || unsafe { GetLongPathNameW(pcwstr(&path.to_win32()), Some(&mut long)) };
        let length = self.control.ask(ask).unwrap_or(0);
        let long = LocalPath::from_utf16(long.get(..length as usize).unwrap_or_default());
        long.is_some_and(|long| long.file_name() == Some(name))
    }
}

/// An open folder that Windows is asked about.
struct Folder {
    handle: OwnedHandle,
    /// Set when there is something. Stays set until the next question.
    done: OwnedHandle,
    /// `u64` for the alignment that Windows wants.
    buffer: Vec<u64>,
    overlapped: Box<OVERLAPPED>,
    /// Windows may write to `buffer` and `overlapped`.
    is_reading: bool,
}

impl Folder {
    /// Asks what changes from now on, or since the last time.
    fn read(&mut self) -> windows::core::Result<()> {
        debug_assert!(!self.is_reading);
        *self.overlapped = OVERLAPPED {
            hEvent: handle(&self.done),
            ..Default::default()
        };
        // SAFETY: buffer and structure stay where they are and are not touched while `is_reading`. `drop` sees to it
        // that Windows is done with them.
        unsafe {
            ReadDirectoryChangesW(
                handle(&self.handle),
                self.buffer.as_mut_ptr().cast(),
                BUFFER as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES,
                None,
                Some(&mut *self.overlapped),
                None,
            )?;
        }
        self.is_reading = true;
        Ok(())
    }

    /// What has come, or `None` if nothing has. No bytes at all mean that events were lost.
    fn take(&mut self) -> Option<windows::core::Result<&[u8]>> {
        // SAFETY: the event is open.
        let done = unsafe { WaitForMultipleObjects(&[handle(&self.done)], false, 0) };
        if !self.is_reading || done != WAIT_OBJECT_0 {
            return None;
        }
        self.is_reading = false;
        let mut length = 0;
        // SAFETY: the question has been answered, so Windows is done with the structure.
        let result = unsafe {
            GetOverlappedResult(handle(&self.handle), &*self.overlapped, &mut length, false)
        };
        Some(result.map(|()| {
            let length = (length as usize).min(BUFFER);
            // SAFETY: Windows has written that many bytes, and writes no more until the next `read`, which needs this
            // borrow to end.
            unsafe { slice::from_raw_parts(self.buffer.as_ptr().cast(), length) }
        }))
    }

    /// The folder's own date, which changes when something is added, removed or renamed in it. Not on FAT.
    fn date(&self) -> Option<Time> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: an open handle and a structure of ours.
        unsafe { GetFileInformationByHandle(handle(&self.handle), &mut info) }.ok()?;
        let written = info.ftLastWriteTime;
        let written = (written.dwHighDateTime as i64) << 32 | written.dwLowDateTime as i64;
        Some(Time::from_filetime(written))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if self.is_reading {
            let mut length = 0;
            // SAFETY: the question is taken back, and then waited for until Windows is done with our memory.
            unsafe {
                let folder = handle(&self.handle);
                let _ = CancelIoEx(folder, Some(&*self.overlapped));
                let _ = GetOverlappedResult(folder, &*self.overlapped, &mut length, true);
            }
        }
    }
}

// The numbers in the buffer are Windows' own.
const _: () = {
    assert!(FILE_ACTION_ADDED.0 == Action::Added as u32);
    assert!(FILE_ACTION_REMOVED.0 == Action::Removed as u32);
    assert!(FILE_ACTION_MODIFIED.0 == Action::Modified as u32);
    assert!(FILE_ACTION_RENAMED_OLD_NAME.0 == Action::RenamedFrom as u32);
    assert!(FILE_ACTION_RENAMED_NEW_NAME.0 == Action::RenamedTo as u32);
};

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::dir::Notice;
    use std::{
        fs,
        io::Read,
        sync::mpsc::{Receiver, channel},
    };

    const WAIT: Duration = Duration::from_secs(5);

    struct Test {
        temp: tempfile::TempDir,
        events: Receiver<WatchEvent>,
        registration: Option<Registration>,
    }

    impl Test {
        fn new() -> Self {
            Self::with(|_| {})
        }

        fn with(prepare: impl FnOnce(&std::path::Path)) -> Self {
            let temp = tempfile::tempdir().unwrap();
            prepare(temp.path());
            thread::sleep(Duration::from_millis(100)); // so that this isn't taken for a change
            let (registration, events) = watch(temp.path());
            // Changes from here on count, although the thread may not have opened the folder yet.
            Self {
                temp,
                events,
                registration: Some(registration),
            }
        }

        fn at(&self, name: &str) -> std::path::PathBuf {
            self.temp.path().join(name)
        }

        /// Everything until nothing comes for a while.
        fn notices(&self) -> Vec<Notice> {
            let mut all = Vec::new();
            let mut wait = WAIT;
            while let Ok(event) = self.events.recv_timeout(wait) {
                match event {
                    WatchEvent::Changed(notices) => all.extend(notices),
                    WatchEvent::Gone => panic!("gone"),
                }
                wait = Duration::from_millis(300);
            }
            all
        }

        /// The watching thread has opened the folder.
        fn ready(self) -> Self {
            thread::sleep(Duration::from_millis(200));
            self
        }
    }

    fn watch(folder: &std::path::Path) -> (Registration, Receiver<WatchEvent>) {
        let (tx, events) = channel();
        let folder = LocalPath::from_path(folder).unwrap();
        let on_event = Box::new(move |event| _ = tx.send(event));
        let watcher = WindowsWatcher::default();
        (watcher.watch(&folder, on_event).unwrap(), events)
    }

    #[test]
    fn what_programs_do() {
        let test = Test::with(|at| fs::write(at.join("old"), "").unwrap()).ready();
        fs::write(test.at("new"), "text").unwrap();
        assert_eq!(test.notices(), [Notice::Added("new".into())]);
        fs::write(test.at("new"), "other text").unwrap();
        assert_eq!(test.notices(), [Notice::Modified("new".into())]);
        fs::rename(test.at("old"), test.at("renamed")).unwrap();
        let renamed = Notice::Renamed {
            from: "old".into(),
            to: "renamed".into(),
        };
        assert_eq!(test.notices(), [renamed]);
        fs::create_dir(test.at("folder")).unwrap();
        fs::remove_file(test.at("renamed")).unwrap();
        let mut notices = test.notices();
        notices.sort_by_key(|n| format!("{n:?}"));
        assert_eq!(
            notices,
            [
                Notice::Added("folder".into()),
                Notice::Removed("renamed".into())
            ]
        );
    }

    #[test]
    fn nothing_is_missed_while_starting() {
        for _ in 0..20 {
            let test = Test::new();
            fs::write(test.at("early"), "").unwrap();
            // Either as itself or as a reason to read the folder again.
            assert!(!test.notices().is_empty());
        }
    }

    #[test]
    fn a_quiet_folder_says_nothing() {
        let test = Test::with(|at| fs::write(at.join("a"), "").unwrap());
        let _ = fs::read(test.at("a"));
        assert!(
            test.events
                .recv_timeout(Duration::from_millis(500))
                .is_err()
        );
    }

    #[test]
    fn the_folder_can_be_deleted() {
        let test = Test::new().ready();
        let folder = test.at("folder");
        fs::create_dir(&folder).unwrap();
        thread::sleep(Duration::from_millis(100)); // so that this isn't taken for a change
        let (_registration, events) = watch(&folder);
        thread::sleep(Duration::from_millis(200));
        fs::remove_dir(&folder).unwrap();
        assert_eq!(events.recv_timeout(WAIT).unwrap(), WatchEvent::Gone);
        assert!(
            events.recv_timeout(WAIT).is_err(),
            "nothing comes after that"
        );
        assert!(!folder.exists());
        let (_registration, events) = watch(&folder);
        assert_eq!(events.recv_timeout(WAIT).unwrap(), WatchEvent::Gone);
    }

    #[test]
    fn stops_when_dropped() {
        let mut test = Test::new().ready();
        let start = Instant::now();
        drop(test.registration.take());
        assert!(start.elapsed() < Duration::from_millis(20));
        // The channel closes when the thread is gone and has dropped the callback.
        assert_eq!(
            test.events.recv_timeout(WAIT),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    fn control() -> Arc<Control> {
        Arc::new(Control {
            wake: event(false).unwrap(),
            orders: Mutex::default(),
            changed: Condvar::new(),
        })
    }

    /// A pipe that nobody writes to stands in for a server that is gone.
    #[test]
    fn stops_while_a_server_does_not_answer() {
        for pause in [0, 1, 50] {
            let (mut nothing, _writer) = std::io::pipe().unwrap();
            let control = control();
            let (tx, rx) = channel();
            let asking = control.clone();
            let thread = thread::spawn(move || {
                let answer = asking.ask(|| nothing.read(&mut [0]).map_err(|e| e.kind()));
                let _ = tx.send((answer, asking.ask(|| ())));
            });
            thread::sleep(Duration::from_millis(pause));
            let start = Instant::now();
            control.stop(thread);
            assert!(start.elapsed() < Duration::from_millis(20));
            let (answer, next) = rx.recv_timeout(WAIT).expect("the call goes on");
            // It didn't begin, or it was given up.
            assert!(answer.is_none_or(|read| read.is_err()));
            assert_eq!(next, None, "nothing begins after that");
        }
    }

    #[test]
    fn a_silent_server_is_asked_for_the_date() {
        let temp = tempfile::tempdir().unwrap();
        let control = control();
        let watch = Watch {
            folder: LocalPath::from_path(temp.path()).unwrap(),
            is_remote: true,
            since: Time::now(),
            control: control.clone(),
            on_event: Box::new(|_| {}),
        };
        let folder = watch.open().unwrap();
        let mut known = watch.date(&folder);
        assert!(known.is_some());
        thread::sleep(Duration::from_millis(50));
        fs::write(temp.path().join("new"), "").unwrap();
        let mut has_changed = |check| {
            control.orders.lock().check = check;
            watch.has_changed(&folder, &mut known)
        };
        assert!(!has_changed(false), "nobody asked");
        assert!(has_changed(true));
        assert!(!has_changed(true), "nothing since the last look");
    }

    #[test]
    fn names_that_look_short() {
        let test = Test::new().ready();
        fs::write(test.at("notes~1.txt"), "").unwrap();
        assert_eq!(test.notices(), [Notice::Added("notes~1.txt".into())]);
        fs::remove_file(test.at("notes~1.txt")).unwrap();
        assert_eq!(test.notices(), [Notice::Rescan]);
    }

    #[test]
    fn long_paths() {
        let temp = tempfile::tempdir().unwrap();
        let long = temp
            .path()
            .join("folder".repeat(20))
            .join("folder".repeat(20));
        let long = LocalPath::from_path(&long).unwrap().to_path_buf();
        fs::create_dir_all(&long).unwrap();
        let (_registration, events) = watch(&long);
        thread::sleep(Duration::from_millis(200));
        while events.try_recv().is_ok() {}
        fs::write(long.join("a"), "").unwrap();
        let event = events.recv_timeout(WAIT).unwrap();
        assert_eq!(event, WatchEvent::Changed(vec![Notice::Added("a".into())]));
    }
}
