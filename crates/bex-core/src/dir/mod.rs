//! The directory model: one open folder, kept in order and up to date, for the UI to draw.
//!
//! ```text
//! DirEngine::open ──► bex-list-n: Backend::list ──batches──► bex-model: sort, merge, filter ──► Arc<Snapshot>
//!                                                                 ▲                                  │
//!                     watcher: Dir::notice, own operations: Dir::apply                            notify ──► UI
//! ```
//!
//! - [`DirEngine`] holds what all folders share. Make one per process.
//! - [`Dir`] is one open folder. A tab keeps one and replaces it when it navigates. Dropping it stops the listing.
//! - [`Snapshot`] is what the UI draws from: immutable, complete, and in order.
//! - [`Selection`] belongs to the UI, which changes it at once and tells nobody.
//!
//! The first batch is published at once, then at most one snapshot every 50 ms while things change. What a person
//! asks for (another order, a filter) is published as soon as it is ready. No thread is left when nothing happens.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use bex_core::{backend::Backends, dir::{DirEngine, Selection, ViewOptions}, location::Location, sort::NaturalKeyer};
//! # let backends = Backends::new();
//! let engine = DirEngine::new(backends, Arc::new(NaturalKeyer));
//! let folder = Location::parse(r"C:\Users\me").unwrap();
//! let dir = engine.open(folder, ViewOptions::default(), || { /* wake the UI: send to a channel it waits on */ });
//! // Then, on the main thread, whenever it was woken:
//! let snapshot = dir.snapshot();
//! for item in snapshot.rows(0..40) {
//!     println!("{} {:?} {}", item.name.display(), item.size, item.file_type.name);
//! }
//! ```

mod entries;
mod model;
mod select;
mod snapshot;
mod view;

use std::{
    ops::ControlFlow,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

pub use entries::Slot;
pub use select::{Selection, SelectionSummary};
pub use snapshot::{FileType, Item, LoadState, RowCache, ScrollAnchor, Snapshot, Timing};
pub use view::{Fit, Matcher, Sort, SortBy, ViewOptions};

use crate::{
    backend::{Backend, Backends},
    entry::{Entry, Kind},
    error::{Error, Result},
    job::Cancel,
    location::Location,
    name::Name,
    sort::SortKeyer,
    worker::Worker,
};
use model::{Message, Model, PUBLISH_EVERY, Urgency};

/// Something that happened to an item in the folder, with everything needed to show it.
///
/// Items are found by exact name. Send these after an operation of our own; for what a watcher reports, which has
/// names only, use [`Notice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A new item. If one with that name is there, it is updated instead.
    Added(Entry),
    /// Size, date or attributes changed. If there is no such item, it is added.
    Modified(Entry),
    /// The item is gone. Unknown names are ignored.
    Removed(Name),
    /// The item has a new name and keeps its slot, and so selection, focus and scroll position. Replaces an item that
    /// already had the new name.
    Renamed {
        /// The name before.
        from: Name,
        /// The item as it is now.
        to: Entry,
    },
}

/// Something that happened to an item in the folder, as a file system watcher reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// An item with this name appeared.
    Added(Name),
    /// The item's data or attributes changed.
    Modified(Name),
    /// The item is gone.
    Removed(Name),
    /// The item has a new name.
    Renamed {
        /// The name before.
        from: Name,
        /// The name now.
        to: Name,
    },
    /// Too much happened to report, or events were lost: the folder has to be read again.
    Rescan,
}

/// More notices than this at once, and reading the whole folder again is cheaper than asking about each item.
const TOO_MANY_NOTICES: usize = 500;

/// Reading the folder again because of notices happens at most this often.
const RESCAN_EVERY: Duration = Duration::from_millis(500);

type Notify = Arc<dyn Fn() + Send + Sync>;

/// What all open folders share: the backends, the sort order and the `bex-model` thread. Cheap to clone.
#[derive(Clone)]
pub struct DirEngine(Arc<Engine>);

struct Engine {
    backends: Backends,
    keyer: Arc<dyn SortKeyer>,
    model: Worker,
    listings: AtomicU64,
}

impl DirEngine {
    /// `keyer` decides the order of names: the platform's on Windows, [`NaturalKeyer`](crate::sort::NaturalKeyer) in
    /// tests. Starts no thread.
    pub fn new(backends: Backends, keyer: Arc<dyn SortKeyer>) -> Self {
        Self(Arc::new(Engine {
            backends,
            keyer,
            model: Worker::new("bex-model"),
            listings: AtomicU64::new(0),
        }))
    }

    /// Opens a folder and starts listing it on a thread of its own. Returns at once.
    ///
    /// `notify` is called after every new snapshot, on the `bex-model` thread. It must only wake the UI, for example
    /// by sending on a channel that a `cx.spawn` task waits on: anything slow in it delays all folders. The task then
    /// takes [`Dir::snapshot`], which is the newest one, however often it was woken.
    pub fn open(
        &self,
        location: Location,
        view: ViewOptions,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Dir {
        let dir = self.make(location, view, Arc::new(notify), true);
        dir.0.start_listing(false);
        dir
    }

    /// A directory that somebody else fills with [`Dir::push`] and [`Dir::finish`], such as search results.
    ///
    /// The same name can appear more than once, since rows may come from different folders. Changes by name then reach
    /// only one of them. Slots count up in the order of `push`, so a `Vec` can hold what else is known about each row.
    pub fn collect(
        &self,
        location: Location,
        view: ViewOptions,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Dir {
        let dir = self.make(location, view, Arc::new(notify), false);
        dir.0.post(Message::Started {
            listing: 0,
            refresh: false,
        });
        dir
    }

    fn make(&self, location: Location, view: ViewOptions, notify: Notify, unique: bool) -> Dir {
        let mut model = Model::new(location.clone(), self.0.keyer.clone(), view, unique);
        let first = Arc::new(model.snapshot());
        model.last_publish = None; // nobody saw that one, so the first batch may go out at once
        Dir(Arc::new(Shared {
            engine: self.clone(),
            location,
            notify,
            snapshot: Mutex::new(first),
            inbox: Mutex::default(),
            model: Mutex::new(model),
            listing: Mutex::default(),
            asker: Worker::new("bex-list-notices"),
        }))
    }
}

/// One open folder. Clones are the same folder.
///
/// Every method returns at once and can be called on the main thread. The effects arrive with the next snapshot. When
/// the last clone is dropped, the listing is cancelled and nothing more is published; let long-lived callbacks hold a
/// [`WeakDir`].
#[derive(Clone)]
pub struct Dir(Arc<Shared>);

/// A [`Dir`] that does not keep the folder open, for the callback of a watcher or a running search.
#[derive(Clone)]
pub struct WeakDir(Weak<Shared>);

struct Shared {
    engine: DirEngine,
    location: Location,
    notify: Notify,
    snapshot: Mutex<Arc<Snapshot>>,
    inbox: Mutex<Inbox>,
    /// Only touched on `bex-model`, so never contended.
    model: Mutex<Model>,
    listing: Mutex<Listing>,
    /// Asks the backend about items that notices named.
    asker: Worker,
}

#[derive(Default)]
struct Inbox {
    messages: Vec<Message>,
    /// A job that will read them is posted.
    awake: bool,
    /// A job that will publish later is posted.
    timer: bool,
}

#[derive(Default)]
struct Listing {
    number: u64,
    cancel: Cancel,
    started: Option<Instant>,
    /// When the last one ended, and how long it took.
    ended: Option<(Instant, Duration)>,
    running: bool,
    /// A rescan is planned.
    planned: bool,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.listing.get_mut().cancel.cancel();
    }
}

impl WeakDir {
    /// The folder, if it is still open.
    pub fn upgrade(&self) -> Option<Dir> {
        self.0.upgrade().map(Dir)
    }
}

impl Dir {
    /// The folder's location.
    pub fn location(&self) -> &Location {
        &self.0.location
    }

    /// The newest snapshot. Before anything has arrived it is empty and [`LoadState::Loading`].
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.0.snapshot.lock().clone()
    }

    /// A handle that doesn't keep the folder open.
    pub fn downgrade(&self) -> WeakDir {
        WeakDir(Arc::downgrade(&self.0))
    }

    /// Changes order, filter and hidden items.
    pub fn set_view(&self, view: ViewOptions) {
        self.0.post(Message::View(view));
    }

    /// Reads the folder again and applies the differences: F5. Rows stay on screen meanwhile, and items that are still
    /// there keep their slots, also when they were renamed on a file system that has ids.
    pub fn refresh(&self) {
        self.0.start_listing(true);
    }

    /// Stops a listing that is running: Esc. The rows that have arrived stay.
    pub fn stop(&self) {
        let mut listing = self.0.listing.lock();
        listing.cancel.cancel();
        (listing.running, listing.planned) = (false, false);
        // Said here and not by the listing thread, which may be stuck in a call to a dead server.
        self.0
            .post(Message::Finished(listing.number, Err(Error::cancelled())));
    }

    /// Applies changes whose details are known, such as the results of our own operations.
    pub fn apply(&self, changes: Vec<Change>) {
        self.0.post(Message::Changes(changes));
    }

    /// Passes on what a watcher saw. New and changed items are looked up on a worker thread, all at once. After
    /// [`Notice::Rescan`], or when there are hundreds, the folder is read again instead, at most twice a second.
    pub fn notice(&self, notices: Vec<Notice>) {
        if notices.is_empty() {
            return;
        }
        if notices.len() > TOO_MANY_NOTICES || notices.contains(&Notice::Rescan) {
            return self.0.plan_rescan();
        }
        let shared = Arc::downgrade(&self.0);
        self.0.asker.post(move || {
            if let Some(shared) = shared.upgrade() {
                shared.look_up(notices);
            }
        });
    }

    /// Keeps an item in its row while its name is edited and after, until [`release`](Self::release), a refresh or
    /// another order. Call it when a rename starts: the watcher may report the new name before we do. Without it the
    /// row jumps away, and Tab would not go on to the next one in the order the person sees.
    pub fn hold(&self, slot: Slot) {
        self.0.post(Message::Hold(slot));
    }

    /// Lets held items move to where their names belong.
    pub fn release(&self) {
        self.0.post(Message::Release);
    }

    /// Sets the size of a folder once it has been counted, or takes it back when it is out of date.
    pub fn set_folder_size(&self, slot: Slot, size: Option<u64>) {
        self.0.post(Message::FolderSize(slot, size));
    }

    /// Gives types the text that Windows uses, by extension in lower case without a dot: `("pdf", "PDF Document")`.
    /// Look at [`Snapshot::types`] to see which extensions the folder has.
    pub fn set_type_names(&self, names: Vec<(Arc<str>, Arc<str>)>) {
        self.0.post(Message::TypeNames(names));
    }

    /// Adds rows to a directory made with [`DirEngine::collect`].
    pub fn push(&self, batch: Vec<Entry>) {
        self.0.post(Message::Batch(0, batch));
    }

    /// Says that no more rows will be pushed, or that finding them failed.
    pub fn finish(&self, result: Result<()>) {
        self.0.post(Message::Finished(0, result));
    }
}

impl Shared {
    fn post(self: &Arc<Self>, message: Message) {
        let mut inbox = self.inbox.lock();
        inbox.messages.push(message);
        if !std::mem::replace(&mut inbox.awake, true) {
            let shared = Arc::downgrade(self);
            self.engine.0.model.post(move || {
                if let Some(shared) = shared.upgrade() {
                    shared.work();
                }
            });
        }
    }

    /// Takes in what has arrived. Runs on `bex-model`.
    fn work(self: &Arc<Self>) {
        let mut model = self.model.lock();
        loop {
            let messages = {
                let mut inbox = self.inbox.lock();
                if inbox.messages.is_empty() {
                    inbox.awake = false;
                    break;
                }
                std::mem::take(&mut inbox.messages)
            };
            for message in messages {
                let urgency = model.handle(message);
                let due = model
                    .last_publish
                    .is_some_and(|last| last.elapsed() >= PUBLISH_EVERY);
                if urgency == Urgency::Now || (urgency == Urgency::Soon && due) {
                    self.publish(&mut model);
                }
            }
        }
        // Until the first publish there is nothing to tell that the initial snapshot doesn't say: it is loading.
        let Some(last) = model.last_publish.filter(|_| model.unpublished) else {
            return;
        };
        let wait = PUBLISH_EVERY.saturating_sub(last.elapsed());
        if wait.is_zero() {
            self.publish(&mut model);
        } else if !std::mem::replace(&mut self.inbox.lock().timer, true) {
            let shared = Arc::downgrade(self);
            self.engine.0.model.post_after(wait, move || {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                shared.inbox.lock().timer = false;
                let mut model = shared.model.lock();
                if model.unpublished {
                    shared.publish(&mut model);
                }
            });
        }
    }

    fn publish(&self, model: &mut Model) {
        let snapshot = Arc::new(model.snapshot());
        let old = std::mem::replace(&mut *self.snapshot.lock(), snapshot);
        drop(old); // outside the lock: the last use of a large snapshot takes a moment to free
        (self.notify)();
    }

    /// Lists the folder on a new thread and leaves the thread of an earlier listing to end on its own.
    ///
    /// A thread per listing, because one that is stuck on a dead server can't be used again.
    fn start_listing(self: &Arc<Self>, refresh: bool) {
        let mut listing = self.listing.lock();
        listing.cancel.cancel();
        let cancel = Cancel::new();
        let number = self.engine.0.listings.fetch_add(1, Relaxed) + 1;
        let started = Some(Instant::now());
        *listing = Listing {
            number,
            cancel: cancel.clone(),
            started,
            ended: None,
            running: true,
            planned: false,
        };
        self.post(Message::Started {
            listing: number,
            refresh,
        });

        let shared = Arc::downgrade(self);
        let (backends, location) = (self.engine.0.backends.clone(), self.location.clone());
        let thread = thread::Builder::new().name(format!("bex-list-{number}"));
        let spawned = thread.spawn(move || {
            let send = |message| match shared.upgrade() {
                Some(shared) => {
                    shared.post(message);
                    ControlFlow::Continue(())
                }
                None => ControlFlow::Break(()),
            };
            let result = backends.for_location(&location).and_then(|backend| {
                // Told after the first rows, because working it out can take a call of its own.
                let mut told = false;
                let result = backend.list(&location, &cancel, &mut |batch| {
                    send(Message::Batch(number, batch))?;
                    if std::mem::replace(&mut told, true) {
                        return ControlFlow::Continue(());
                    }
                    send(Message::Caps(backend.caps()))
                });
                if !told {
                    let _ = send(Message::Caps(backend.caps()));
                }
                result.map_err(|e| e.or_at(&location))
            });
            let _ = send(Message::Finished(number, result));
            if let Some(shared) = shared.upgrade() {
                shared.listing_ended(number);
            }
        });
        if let Err(e) = spawned {
            listing.running = false;
            self.post(Message::Finished(number, Err(e.into())));
        }
    }

    fn listing_ended(self: &Arc<Self>, number: u64) {
        let mut listing = self.listing.lock();
        if listing.number != number || !listing.running {
            return; // another one has started, or this one was stopped
        }
        listing.running = false;
        listing.ended = listing.started.map(|at| (Instant::now(), at.elapsed()));
        if std::mem::take(&mut listing.planned) {
            drop(listing);
            self.plan_rescan();
        }
    }

    /// Reads the folder again soon. A listing that is running is left to finish first: starting over each time
    /// something changes would never get to the end of a slow folder.
    fn plan_rescan(self: &Arc<Self>) {
        let mut listing = self.listing.lock();
        if std::mem::replace(&mut listing.planned, true) || listing.running {
            return;
        }
        let wait = listing.ended.map_or(Duration::ZERO, |(at, took)| {
            took.max(RESCAN_EVERY).saturating_sub(at.elapsed())
        });
        let shared = Arc::downgrade(self);
        self.asker.post_after(wait, move || {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let planned = shared.listing.lock().planned; // no more if the person pressed F5 meanwhile, or Esc
            if planned {
                shared.start_listing(true);
            }
        });
    }

    /// Turns names into changes by asking the backend about each. Runs on `bex-list-notices`.
    fn look_up(self: &Arc<Self>, notices: Vec<Notice>) {
        let Ok(backend) = self.engine.0.backends.for_location(&self.location) else {
            return;
        };
        let stat = |name: &Name| self.stat(&*backend, name);
        // One name often shows up several times in a row. Only the state after the last mention counts.
        let last_mention = |at: usize, name: &Name| {
            !notices[at + 1..]
                .iter()
                .any(|n| matches!(n, Notice::Added(n) | Notice::Modified(n) if n == name))
        };
        let mut changes = Vec::with_capacity(notices.len());
        for (at, notice) in notices.iter().enumerate() {
            changes.extend(match notice {
                Notice::Added(name) | Notice::Modified(name) => {
                    if last_mention(at, name) {
                        stat(name).map(Change::Modified)
                    } else {
                        None
                    }
                }
                Notice::Removed(name) => Some(Change::Removed(name.clone())),
                Notice::Renamed { from, to } => Some(match stat(to) {
                    Some(to) => Change::Renamed {
                        from: from.clone(),
                        to,
                    },
                    None => Change::Removed(from.clone()),
                }),
                Notice::Rescan => None,
            });
        }
        self.post(Message::Changes(changes));
    }

    /// `None` if the item can't be asked about, which nearly always means that it is gone again.
    fn stat(&self, backend: &dyn Backend, name: &Name) -> Option<Entry> {
        let mut entry = backend.stat(&self.location.child(name, Kind::File)?).ok()?;
        entry.name = name.clone(); // the exact spelling the listing and later notices use
        Some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        error::ErrorKind,
        location::Scheme,
        sort::NaturalKeyer,
        testing::{MemBackend, Op, at},
    };
    use std::sync::mpsc::{Receiver, channel};

    const WAIT: Duration = Duration::from_secs(5);

    struct Test {
        disk: MemBackend,
        engine: DirEngine,
        dir: Dir,
        woken: Receiver<Instant>,
    }

    /// `C:\f` with files `0` to `files - 1`, in batches of 10. `prepare` runs before it is opened.
    fn open(files: usize, prepare: impl FnOnce(&MemBackend)) -> Test {
        let disk = MemBackend::new();
        disk.set_batch(10);
        disk.add_dir(&at(r"C:\f"));
        (0..files)
            .rev()
            .for_each(|i| disk.add_file(&at(&format!(r"C:\f\{i}")), [0]));
        prepare(&disk);
        let backends = Backends::new();
        backends.register(Scheme::Local, {
            let disk = disk.clone();
            move |_, _| Ok(Arc::new(disk.clone()))
        });
        let engine = DirEngine::new(backends, Arc::new(NaturalKeyer));
        let (tx, woken) = channel();
        let notify = move || _ = tx.send(Instant::now());
        let dir = engine.open(at(r"C:\f"), ViewOptions::default(), notify);
        Test {
            disk,
            engine,
            dir,
            woken,
        }
    }

    impl Test {
        /// The first snapshot that fits.
        fn until(&self, what: &str, fits: impl Fn(&Snapshot) -> bool) -> Arc<Snapshot> {
            let start = Instant::now();
            loop {
                let now = self.dir.snapshot();
                if fits(&now) {
                    return now;
                }
                let left = WAIT
                    .checked_sub(start.elapsed())
                    .unwrap_or_else(|| panic!("never: {what}"));
                _ = self.woken.recv_timeout(left);
            }
        }

        fn done(&self) -> Arc<Snapshot> {
            self.until("done", |s| matches!(s.state(), LoadState::Done))
        }

        /// Nothing is published any more once the last news is out.
        fn quiet(&self) {
            thread::sleep(PUBLISH_EVERY + Duration::from_millis(20));
            while self.woken.try_recv().is_ok() {}
            assert!(
                self.woken.recv_timeout(Duration::from_millis(150)).is_err(),
                "published without news"
            );
        }
    }

    fn names(snapshot: &Snapshot) -> Vec<String> {
        snapshot
            .rows(0..usize::MAX)
            .map(|r| r.name.display().into_owned())
            .collect()
    }

    #[test]
    fn lists_in_order() {
        let test = open(95, |_| {});
        let snapshot = test.done();
        assert_eq!(
            names(&snapshot),
            (0..95).map(|i| i.to_string()).collect::<Vec<_>>()
        );
        assert_eq!(snapshot.total(), 95);
        assert!(snapshot.timing().listed.is_some());
        assert_eq!(
            test.until("caps", |s| s.caps().is_some()).caps(),
            Some(test.disk.caps())
        );
        assert_eq!(test.dir.location(), &at(r"C:\f"));
    }

    #[test]
    fn the_first_batch_shows_before_the_second_arrives() {
        let mut gate = None;
        let test = open(95, |disk| gate = Some(disk.stall(Op::Batch, 2)));
        let snapshot = test.until("rows", |s| !s.is_empty());
        assert_eq!(
            (snapshot.len(), snapshot.state()),
            (10, &LoadState::Loading)
        );
        assert_eq!(
            test.disk.calls(Op::Batch),
            2,
            "the second was asked for, and no more"
        );
        drop(gate);
        assert_eq!(test.done().len(), 95);
    }

    #[test]
    fn publishes_at_most_every_50_ms_while_loading() {
        let test = open(0, |_| {});
        test.done();
        while test.woken.try_recv().is_ok() {}
        let start = Instant::now();
        for i in 0..300 {
            test.dir.apply(vec![Change::Added(Entry::file(
                format!("n{i}").as_str(),
                1,
            ))]);
            thread::sleep(Duration::from_micros(700));
        }
        let took = start.elapsed();
        assert_eq!(test.until("all", |s| s.len() == 300).len(), 300);
        test.quiet();
        let limit = took.as_millis() / PUBLISH_EVERY.as_millis() + 2;
        // `until` ate some of the notifications, so the count comes from the snapshots themselves.
        let published = test.dir.snapshot().sequence();
        assert!(
            published as u128 <= limit + 4,
            "{published} snapshots in {took:?}"
        );
    }

    #[test]
    fn stops_and_goes_on() {
        let mut gate = None;
        let test = open(95, |disk| gate = Some(disk.stall(Op::Batch, 3)));
        test.until("two batches", |s| s.len() == 20);
        test.dir.stop();
        let stopped = test.until("stopped", |s| matches!(s.state(), LoadState::Stopped));
        assert_eq!(stopped.len(), 20);
        drop(gate); // the old listing wakes up and has nothing to say any more
        test.quiet();
        assert_eq!(test.dir.snapshot().len(), 20);

        let slot = stopped.slot(3).unwrap();
        test.dir.refresh();
        let all = test.done();
        assert_eq!(all.len(), 95);
        assert_eq!(
            all.item(slot).unwrap().name,
            stopped.item(slot).unwrap().name
        );
    }

    #[test]
    fn a_failure_keeps_the_rows() {
        let test = open(95, |disk| disk.fail(Op::Batch, 3, ErrorKind::Offline));
        let failed = test.until("failed", |s| matches!(s.state(), LoadState::Failed(_)));
        let LoadState::Failed(error) = failed.state() else {
            unreachable!()
        };
        assert_eq!(
            (error.kind(), error.location(), failed.len()),
            (ErrorKind::Offline, Some(&at(r"C:\f")), 20)
        );

        let test = open(0, |disk| {
            disk.refuse(&at(r"C:\f"), Some(ErrorKind::AccessDenied))
        });
        let failed = test.until("failed", |s| matches!(s.state(), LoadState::Failed(_)));
        assert!(failed.is_empty());
        test.disk.refuse(&at(r"C:\f"), None);
        test.dir.refresh();
        test.done();
    }

    #[test]
    fn closing_ends_the_listing() {
        let mut gate = None;
        let test = open(95, |disk| gate = Some(disk.stall(Op::Batch, 2)));
        test.until("rows", |s| !s.is_empty());
        let weak = test.dir.downgrade();
        assert!(weak.upgrade().is_some());
        let Test {
            disk, dir, woken, ..
        } = test;
        drop(dir);
        drop(gate);
        assert!(weak.upgrade().is_none());
        while woken.recv_timeout(Duration::from_millis(100)).is_ok() {} // ends because the callback is gone too
        assert_eq!(disk.calls(Op::Batch), 2);
    }

    #[test]
    fn what_a_watcher_says_is_looked_up() {
        let test = open(5, |_| {});
        let slot = test.done().slot(1).unwrap();
        test.disk.add_file(&at(r"C:\f\new"), [0; 7]);
        test.disk.add_file(&at(r"C:\f\0"), [0; 9]);
        test.disk
            .rename(&at(r"C:\f\1"), &at(r"C:\f\1b"), false)
            .unwrap();
        test.disk.delete(&at(r"C:\f\2")).unwrap();
        test.dir.notice(vec![
            Notice::Added("new".into()),
            Notice::Modified("new".into()),
            Notice::Added("came-and-went".into()),
            Notice::Modified("0".into()),
            Notice::Renamed {
                from: "1".into(),
                to: "1b".into(),
            },
            Notice::Removed("2".into()),
        ]);
        let now = test.until("changes", |s| {
            s.len() == 5 && s.find("new".into()).is_some()
        });
        assert_eq!(names(&now), ["0", "1b", "3", "4", "new"]);
        assert_eq!(now.row(0).unwrap().size, Some(9));
        assert_eq!(now.slot(1), Some(slot));
        assert_eq!(test.disk.calls(Op::Stat), 4, "one per name");
        assert_eq!(test.disk.calls(Op::List), 1);
    }

    #[test]
    fn many_notices_read_the_folder_again_but_not_often() {
        let test = open(5, |_| {});
        test.done();
        test.disk.add_file(&at(r"C:\f\new"), []);
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(700) {
            test.dir.notice(vec![Notice::Rescan]);
            thread::sleep(Duration::from_millis(5));
        }
        test.until("new", |s| s.len() == 6);
        thread::sleep(RESCAN_EVERY + Duration::from_millis(100));
        let lists = test.disk.calls(Op::List);
        assert!((2..=4).contains(&lists), "{lists} listings");
        assert_eq!(test.disk.calls(Op::Stat), 0);
    }

    #[test]
    fn a_slow_listing_is_not_started_over_by_notices() {
        let mut gate = None;
        let test = open(95, |disk| gate = Some(disk.stall(Op::Batch, 2)));
        test.until("rows", |s| !s.is_empty());
        (0..10).for_each(|_| test.dir.notice(vec![Notice::Rescan]));
        thread::sleep(Duration::from_millis(50));
        assert_eq!(test.disk.calls(Op::List), 1);
        drop(gate);
        test.done();
        thread::sleep(RESCAN_EVERY + Duration::from_millis(200));
        assert_eq!(
            test.disk.calls(Op::List),
            2,
            "once more after it, because something had changed"
        );
    }

    #[test]
    fn view_changes_are_answered_at_once() {
        let test = open(30, |_| {});
        test.done();
        let start = Instant::now();
        test.dir.set_view(ViewOptions {
            filter: "2".into(),
            ..Default::default()
        });
        let found = test.until("filtered", |s| s.view().filter == "2");
        assert_eq!(
            names(&found),
            [
                "2", "12", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29"
            ]
        );
        assert!(
            start.elapsed() < Duration::from_millis(40),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn collected_rows_can_share_a_name() {
        let test = open(0, |_| {});
        let results = test
            .engine
            .collect(Location::Home, ViewOptions::default(), || {});
        results.push(vec![Entry::file("b", 1), Entry::file("a", 2)]);
        results.push(vec![Entry::file("a", 3)]);
        results.finish(Ok(()));
        let start = Instant::now();
        while !matches!(results.snapshot().state(), LoadState::Done) {
            assert!(start.elapsed() < WAIT);
            thread::yield_now();
        }
        let rows: Vec<_> = results
            .snapshot()
            .rows(0..9)
            .map(|r| (r.name.display().into_owned(), r.slot.index()))
            .collect();
        assert_eq!(rows, [("a".into(), 1), ("a".into(), 2), ("b".into(), 0)]);
    }
}
