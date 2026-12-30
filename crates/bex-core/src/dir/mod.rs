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
//!   Each has its own `bex-model` thread while it has something to do, so a folder of a million items in one tab
//!   doesn't hold up the first rows in another.
//! - [`Snapshot`] is what the UI draws from: immutable, complete, and in order.
//! - [`Selection`] belongs to the UI, which changes it at once and tells nobody.
//!
//! The first batch is published at once, then at most one snapshot every 50 ms while things change, and fewer in a
//! folder so large that making one takes a while. What a person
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
mod group;
mod model;
mod notices;
mod select;
mod snapshot;
mod view;

use std::{
    collections::VecDeque,
    ops::ControlFlow,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

pub use entries::Slot;
pub use group::{Date, Days, Group, GroupBy, Grouping};
pub use model::TypeNames;
pub use select::{Selection, SelectionSummary};
pub use snapshot::{FileType, Item, LoadState, RowCache, ScrollAnchor, Snapshot, Timing};
pub use view::{Fit, Matcher, Sort, SortBy, ViewOptions};

use crate::{
    backend::{Backend, Backends, Caps, ListPlace},
    entry::{Entry, Kind},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::Location,
    name::Name,
    sort::SortKeyer,
    worker::Worker,
};
use model::{Message, Model, Start, Urgency};
use notices::{Found, GRACE, Leaving, Notices};

/// Something that happened to an item in a folder, with everything needed to show it.
///
/// Items are found by exact name, and in S3, where a file and a folder can share one, by kind as well. Send these
/// after an operation of our own; for what a watcher reports, which has names only, use [`Notice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A new item. If one with that name is there, it is updated instead.
    Added(Entry),
    /// Size, date or attributes changed. If there is no such item, it is added.
    Modified(Entry),
    /// The item is gone. Unknown names are ignored. The kind is needed in S3 only: `None` means whatever has the name.
    Removed(Name, Option<Kind>),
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

/// Reading the folder again because of notices happens at most this often.
const RESCAN_EVERY: Duration = Duration::from_millis(500);

type Notify = Arc<dyn Fn() + Send + Sync>;

/// What all open folders share: the backends and the sort order. Cheap to clone.
#[derive(Clone)]
pub struct DirEngine(Arc<Engine>);

struct Engine {
    backends: Backends,
    keyer: Arc<dyn SortKeyer>,
    listings: AtomicU64,
    type_names: Arc<TypeNames>,
}

impl DirEngine {
    /// `keyer` decides the order of names: the platform's on Windows, [`NaturalKeyer`](crate::sort::NaturalKeyer) in
    /// tests. Starts no thread.
    pub fn new(backends: Backends, keyer: Arc<dyn SortKeyer>) -> Self {
        Self(Arc::new(Engine {
            backends,
            keyer,
            listings: AtomicU64::new(0),
            type_names: Arc::default(),
        }))
    }

    /// The names of file types that all folders of this engine start with.
    pub fn type_names(&self) -> &TypeNames {
        &self.0.type_names
    }

    /// Opens a folder and starts listing it on a thread of its own. Returns at once.
    ///
    /// `notify` is called after every new snapshot, on the folder's `bex-model` thread. It must only wake the UI, for
    /// example by sending on a channel that a `cx.spawn` task waits on: anything slow in it delays the next snapshot.
    /// The task then takes [`Dir::snapshot`], which is the newest one, however often it was woken.
    ///
    /// A place that sets [`Caps::list_limit`] is not read to its end: see [`LoadState::Partial`].
    pub fn open(
        &self,
        location: Location,
        view: ViewOptions,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Dir {
        let dir = self.make(location, view, Arc::new(notify), false);
        dir.0.start_listing(Start::New);
        dir
    }

    /// Search results: rows from many folders, which somebody else finds and gives to [`Dir::push`].
    ///
    /// `location` is where the search began. It is for the title; **where a row is, is what `push` said**, and what
    /// [`Snapshot::location_of`] and [`Item::folder`] answer. `caps` is what can be done with the rows, nearly always
    /// the [`Caps`] of the folder that is searched.
    ///
    /// Everything else works as in a folder, with these differences:
    ///
    /// - The same name can appear many times. Changes need a folder: use [`Dir::apply_in`], which updates, renames and
    ///   removes rows, and adds none, because it doesn't know what the search is for. [`Dir::apply`] and
    ///   [`Dir::notice`], which have names only, do nothing.
    /// - There is nothing to list, so [`Dir::refresh`], [`Dir::load_more`] and [`Dir::load_all`] do nothing. To search
    ///   again, collect into a new one.
    /// - Slots count up in the order of `push`, so a `Vec` can hold what else is known about each row, and
    ///   [`SortBy::Arrival`] keeps that order.
    pub fn collect(
        &self,
        location: Location,
        caps: Caps,
        view: ViewOptions,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Dir {
        let dir = self.make(location, view, Arc::new(notify), true);
        dir.0.post(Message::Caps(caps));
        dir.0.post(Message::Started(0, Start::New));
        dir
    }

    fn make(&self, location: Location, view: ViewOptions, notify: Notify, collected: bool) -> Dir {
        let mut model = Model::new(location.clone(), self.0.keyer.clone(), view, collected);
        model.type_names = self.0.type_names.clone();
        let first = Arc::new(model.snapshot());
        model.last_publish = None; // nobody saw that one, so the first batch may go out at once
        Dir(Arc::new(Shared {
            engine: self.clone(),
            location,
            spelled: OnceLock::new(),
            collected,
            notify,
            snapshot: Mutex::new(first),
            inbox: Mutex::default(),
            worker: Worker::new("bex-model"),
            model: Mutex::new(model),
            listing: Mutex::default(),
            asker: Worker::new("bex-list-notices"),
            noticed: Mutex::default(),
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
    /// The same place as the disk writes it, if that is known by now.
    spelled: OnceLock<Location>,
    /// Filled with `push`, not listed.
    collected: bool,
    notify: Notify,
    snapshot: Mutex<Arc<Snapshot>>,
    inbox: Mutex<Inbox>,
    /// `bex-model`, of this folder alone.
    worker: Worker,
    /// Only touched on `bex-model`, so never contended.
    model: Mutex<Model>,
    listing: Mutex<Listing>,
    /// Asks the backend about items that notices named.
    asker: Worker,
    noticed: Mutex<Noticed>,
}

/// What a watcher said and the model doesn't know yet.
#[derive(Default)]
struct Noticed {
    /// Names nobody has looked up yet.
    waiting: Notices,
    /// Items that are gone, unless they come back in a moment.
    leaving: Leaving,
}

#[derive(Default)]
struct Inbox {
    messages: VecDeque<Message>,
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
    /// See [`Dir::leave`].
    left: bool,
    /// Where the rows that are shown end, if there is more. Moves on with every batch.
    rest: Option<ListPlace>,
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
        self.0.spelled.get().unwrap_or(&self.0.location)
    }

    /// Says how the disk writes the path of this folder, which was opened with other capitals: `C:\Users\sam` for
    /// `c:\USERS\sam`. The next snapshot has it. Once per folder; for another place it does nothing. Returns whether
    /// [`location`](Self::location) is written like that now.
    pub fn respell(&self, location: &Location) -> bool {
        if location.is_same(&self.0.location) && self.0.spelled.set(location.clone()).is_ok() {
            self.0.post(Message::Respelled(location.clone()));
        }
        self.location() == location
    }

    /// The newest snapshot. Before anything has arrived it is empty and [`LoadState::Loading`].
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.0.snapshot()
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
    /// there keep their slots, also when they were renamed on a file system that has ids. Held rows are released. Where
    /// a part of the folder was loaded, a part of that size is read again.
    ///
    /// Does nothing for search results.
    pub fn refresh(&self) {
        if !self.0.collected {
            self.0.post(Message::Release);
            self.0.start_listing(Start::Again);
        }
    }

    /// Whether a snapshot has the end of the newest listing in it. Its [`state`](Snapshot::state) alone doesn't say it:
    /// right after [`refresh`](Self::refresh), and for a moment after the disk has answered, the newest snapshot is
    /// still from before.
    pub fn is_up_to_date(&self, snapshot: &Snapshot) -> bool {
        let listing = self.0.listing.lock();
        !listing.running && listing.number == snapshot.ended
    }

    /// Loads the next part of a folder that is [`LoadState::Partial`]: call it when the person scrolls near the end.
    /// It shows as [`LoadState::Loading`] again until the part is there. Also goes on after [`stop`](Self::stop) and
    /// after a failure. Does nothing when there is no more, or when it is loading already, so it can be called as
    /// often as the list scrolls.
    pub fn load_more(&self) {
        self.0.load_rest(false);
    }

    /// The same, up to the end: "Load all". Ordering by another column than the name needs it to be right.
    pub fn load_all(&self) {
        self.0.load_rest(true);
    }

    /// Stops a listing that is running: Esc. The rows that have arrived stay. For search results it only says so: who
    /// finds them has to be stopped as well.
    pub fn stop(&self) {
        let mut listing = self.0.listing.lock();
        if !listing.running && !self.0.collected {
            return;
        }
        listing.cancel.cancel();
        (listing.running, listing.planned) = (false, false);
        // Said here and not by the listing thread, which may be stuck in a call to a dead server.
        self.0
            .post(Message::Finished(listing.number, Err(Error::cancelled())));
    }

    /// Ends everything that goes on in the folder or is planned, until [`refresh`](Self::refresh): for a folder that is
    /// kept while nobody looks at it. Unlike after [`stop`](Self::stop), what a watcher has said is forgotten too, so
    /// the rows are out of date from here on.
    pub fn leave(&self) {
        self.stop();
        {
            let mut listing = self.0.listing.lock();
            (listing.left, listing.planned) = (true, false);
        }
        *self.0.noticed.lock() = Noticed::default();
    }

    /// Applies changes to items in this folder whose details are known: the results of our own operations. They show
    /// with the next snapshot, also while the folder is still loading or is being read again, and win over what that
    /// listing says about the same names.
    pub fn apply(&self, changes: Vec<Change>) {
        self.0.post(Message::Changes(None, changes));
    }

    /// The same for changes to items in `folder`, wherever this directory is: for telling every open one about an
    /// operation. An open folder takes in what happened in itself, and search results what happened to their rows.
    pub fn apply_in(&self, folder: &Location, changes: Vec<Change>) {
        if self.0.collected || folder.is_same(&self.0.location) {
            self.0.post(Message::Changes(Some(folder.clone()), changes));
        }
    }

    /// Passes on what a watcher saw. Call it as often as the watcher reports something.
    ///
    /// Each name is looked up on a worker thread, once, however often it was mentioned before that. What counts is
    /// what is there then: a program that saves by writing another file and giving it the old name is seen as changing
    /// the file, which keeps its place in the selection. For the same reason an item that is gone disappears a quarter
    /// of a second later. After [`Notice::Rescan`], or when there are hundreds of names, the folder is read again
    /// instead, at most twice a second.
    pub fn notice(&self, notices: Vec<Notice>) {
        if notices.is_empty() || self.0.collected {
            return;
        }
        let mut noticed = self.0.noticed.lock();
        let posted = !noticed.waiting.is_empty(); // somebody will come for them
        if !noticed.waiting.add(notices) {
            *noticed = Noticed::default(); // the listing will tell
            drop(noticed);
            return self.0.plan_rescan();
        }
        drop(noticed);
        if !posted {
            let shared = Arc::downgrade(&self.0);
            self.0.asker.post(move || Shared::look_up(&shared));
        }
    }

    /// Keeps an item where it is while its name is edited and after, in every order and whatever the filter says about
    /// the new name, until [`release`](Self::release), [`refresh`](Self::refresh), or another order or filter. Call it
    /// when a rename starts: the watcher may report the new name before we do. Without it the row jumps away, and Tab
    /// would not go on to the next one in the order the person sees.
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

    /// Adds rows to a directory made with [`DirEngine::collect`]: items that were found in `folder`. Share one `Arc`
    /// between the batches of a folder, as [`Backend::walk`] gives them.
    pub fn push(&self, folder: Arc<Location>, batch: Vec<Entry>) {
        if self.0.collected {
            self.0.post(Message::Found(folder, batch));
        }
    }

    /// Says that no more rows will be pushed, or that finding them failed.
    pub fn finish(&self, result: Result<()>) {
        if self.0.collected {
            self.0.post(Message::Finished(0, result.map(|()| false)));
        }
    }
}

impl Shared {
    fn post(self: &Arc<Self>, message: Message) {
        let mut inbox = self.inbox.lock();
        inbox.messages.push_back(message);
        if !std::mem::replace(&mut inbox.awake, true) {
            let shared = Arc::downgrade(self);
            self.worker.post(move || {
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
            let message = {
                let mut inbox = self.inbox.lock();
                let next = inbox.messages.pop_front();
                inbox.awake = next.is_some();
                next
            };
            let Some(message) = message else { break };
            // A bug in here must not leave the folder without a model: the next message may well be fine.
            let urgency = catch_unwind(AssertUnwindSafe(|| model.handle(message)));
            let urgency = urgency.unwrap_or_else(|_| {
                log::error!("{}: the directory model panicked", self.location);
                Urgency::Now
            });
            let due = model.next_publish().is_some_and(|wait| wait.is_zero());
            if urgency == Urgency::Now || (urgency == Urgency::Soon && due) {
                self.publish(&mut model);
            }
        }
        // Until the first publish there is nothing to tell that the initial snapshot doesn't say: it is loading.
        let Some(wait) = model.next_publish().filter(|_| model.unpublished) else {
            return;
        };
        if wait.is_zero() {
            self.publish(&mut model);
        } else if !std::mem::replace(&mut self.inbox.lock().timer, true) {
            let shared = Arc::downgrade(self);
            self.worker.post_after(wait, move || {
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
        let start = Instant::now();
        match catch_unwind(AssertUnwindSafe(|| model.snapshot())) {
            Ok(snapshot) => {
                let old = std::mem::replace(&mut *self.snapshot.lock(), Arc::new(snapshot));
                drop(old); // outside the lock: the last use of a large snapshot takes a moment to free
            }
            Err(_) => {
                log::error!("{}: making a snapshot panicked", self.location);
                model.unpublished = false; // trying again with the same data would end the same way
            }
        }
        model.publish_took = start.elapsed();
        if catch_unwind(AssertUnwindSafe(|| (self.notify)())).is_err() {
            log::error!("{}: the callback for new snapshots panicked", self.location);
        }
    }

    /// Goes on with a listing that stopped before the end.
    fn load_rest(self: &Arc<Self>, all: bool) {
        let mut listing = self.listing.lock();
        if listing.running {
            return;
        }
        if listing.rest.is_some() {
            self.list(&mut listing, Start::More, all);
        }
    }

    fn start_listing(self: &Arc<Self>, start: Start) {
        self.list(&mut self.listing.lock(), start, false);
    }

    /// Lists the folder on a new thread and leaves the thread of an earlier listing to end on its own.
    ///
    /// A thread per listing, because one that is stuck on a dead server can't be used again.
    fn list(self: &Arc<Self>, listing: &mut Listing, start: Start, all: bool) {
        listing.cancel.cancel();
        let rest = listing.rest.take();
        let cancel = Cancel::new();
        let number = self.engine.0.listings.fetch_add(1, Relaxed) + 1;
        *listing = Listing {
            number,
            cancel: cancel.clone(),
            started: Some(Instant::now()),
            ended: None,
            running: true,
            planned: false,
            left: false,
            rest: rest.clone(),
        };
        self.post(Message::Started(number, start));

        let task = ListTask {
            shared: Arc::downgrade(self),
            location: self.location.clone(),
            number,
            cancel,
            // Reading a part again must not lose what was loaded behind it.
            at_least: match start {
                Start::Again => self.snapshot.lock().total(),
                Start::New | Start::More => 0,
            },
            all,
            // The rows that are there stay if reading them again fails, and with them the place behind them.
            keep_rest: start == Start::Again && rest.is_some(),
            from: rest.filter(|_| start == Start::More),
        };
        let backends = self.engine.0.backends.clone();
        let thread = thread::Builder::new().name(format!("bex-list-{number}"));
        if let Err(e) = thread.spawn(move || task.run(&backends)) {
            listing.running = false;
            self.post(Message::Finished(number, Err(e.into())));
        }
    }

    /// Notes that a listing is over, tells the model, and starts the next one if things changed meanwhile. For one
    /// that ended well, `rest` is where the next one can go on.
    fn listing_ended(self: &Arc<Self>, number: u64, result: Result<bool>, rest: Option<ListPlace>) {
        let mut listing = self.listing.lock();
        if listing.number != number || !listing.running {
            return; // another one has started, or it was stopped, and the model knows
        }
        if result.is_ok() {
            listing.rest = rest;
        }
        listing.running = false;
        listing.ended = listing.started.map(|at| (Instant::now(), at.elapsed()));
        self.post(Message::Finished(number, result));
        if std::mem::take(&mut listing.planned) {
            drop(listing);
            self.plan_rescan();
        }
    }

    /// Reads the folder again soon. A listing that is running is left to finish first: starting over each time
    /// something changes would never get to the end of a slow folder.
    fn plan_rescan(self: &Arc<Self>) {
        let mut listing = self.listing.lock();
        if listing.left {
            return;
        }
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
                shared.start_listing(Start::Again);
            }
        });
    }

    /// Turns names into changes by asking the backend about each. Runs on `bex-list-notices`.
    ///
    /// Holds on to the folder only between two questions. A question can take a minute on a dead server, and the
    /// folder has to be able to close meanwhile, and the rest of the questions has to end with it.
    fn look_up(this: &Weak<Self>) {
        let Some(shared) = this.upgrade() else { return };
        let waiting = std::mem::take(&mut shared.noticed.lock().waiting);
        let Ok(backend) = shared.engine.0.backends.for_location(&shared.location) else {
            return;
        };
        let ignore_case = !shared.snapshot().caps().is_some_and(|c| c.case_sensitive);
        let location = shared.location.clone();
        drop(shared);
        let found = waiting.look_up(ignore_case, |name| {
            let for_nothing = {
                let shared = this.upgrade()?;
                let listing = shared.listing.lock();
                listing.planned || listing.left
            };
            (!for_nothing).then(|| stat(&*backend, &location, name))
        });
        let (Some((changes, gone)), Some(shared)) = (found, this.upgrade()) else {
            return;
        };
        if !gone.is_empty() {
            shared.noticed.lock().leaving.add(gone, Instant::now());
            let this = this.clone();
            shared
                .asker
                .post_after(GRACE + Duration::from_millis(1), move || {
                    if let Some(shared) = this.upgrade() {
                        let due = shared.noticed.lock().leaving.take_due(Instant::now());
                        shared.tell(due);
                    }
                });
        }
        shared.noticed.lock().leaving.keep(&changes);
        shared.tell(changes);
    }

    fn tell(self: &Arc<Self>, changes: Vec<Change>) {
        if !changes.is_empty() {
            self.post(Message::Noticed(changes));
        }
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.lock().clone()
    }
}

fn stat(backend: &dyn Backend, folder: &Location, name: &Name) -> Found {
    let Some(at) = folder.child(name, Kind::File) else {
        return Found::Unknown;
    };
    match backend.stat(&at) {
        Ok(entry) => Found::There(Box::new(Entry {
            name: name.clone(), // the exact spelling the listing and later notices use
            ..entry
        })),
        Err(e) if e.kind() == ErrorKind::NotFound => Found::Gone,
        Err(e) => {
            log::debug!("can't look up a changed item: {e}");
            Found::Unknown
        }
    }
}

/// One listing, on its own thread. Doesn't keep the folder open.
struct ListTask {
    shared: Weak<Shared>,
    location: Location,
    number: u64,
    cancel: Cancel,
    /// Items to read before stopping, if it is allowed to stop.
    at_least: usize,
    /// Don't stop.
    all: bool,
    /// Where to begin. Moves with every batch.
    from: Option<ListPlace>,
    /// Say only at the end how far it got.
    keep_rest: bool,
}

impl ListTask {
    fn run(mut self, backends: &Backends) {
        // A bug in a backend is an error like any other, and not a folder that loads for ever.
        let result = catch_unwind(AssertUnwindSafe(|| self.list(backends)));
        let result = result.unwrap_or_else(|_| {
            Err(Error::other("Bex has a bug: the listing panicked").at(&self.location))
        });
        if let Some(shared) = self.shared.upgrade() {
            let rest = self.from.filter(|_| result == Ok(true));
            shared.listing_ended(self.number, result, rest);
        }
    }

    fn send(&self, message: Message) -> ControlFlow<()> {
        match self.shared.upgrade() {
            Some(shared) => {
                shared.post(message);
                ControlFlow::Continue(())
            }
            None => ControlFlow::Break(()),
        }
    }

    /// Whether there is more.
    fn list(&mut self, backends: &Backends) -> Result<bool> {
        let backend = backends.for_location(&self.location)?;
        let mut count = 0;
        // Asked for after the first rows, because working it out can take a call of its own.
        let mut caps = None;
        let more = loop {
            let (from, mut stopped) = (self.from.clone(), false);
            let result =
                backend.list_from(&self.location, from.as_ref(), &self.cancel, &mut |batch| {
                    count += batch.len();
                    self.send(Message::Batch(self.number, batch))?;
                    let caps = match caps {
                        Some(caps) => caps,
                        None => {
                            let new = *caps.insert(backend.caps());
                            self.send(Message::Caps(new))?;
                            new
                        }
                    };
                    // Where there can be too much, every batch ends with the place where the next one begins.
                    stopped = caps.list_limit.is_some();
                    match stopped {
                        true => ControlFlow::Break(()),
                        false => ControlFlow::Continue(()),
                    }
                });
            let next = result.map_err(|e| e.or_at(&self.location))?;
            self.cancel.check()?;
            let limit = caps.and_then(|caps| caps.list_limit).unwrap_or(0) as usize;
            let Some(next) = next else { break false };
            self.move_on(next);
            if !stopped || (!self.all && count >= limit.max(self.at_least)) {
                break true;
            }
        };
        if caps.is_none() {
            let _ = self.send(Message::Caps(backend.caps()));
        }
        Ok(more)
    }

    /// Notes where the next batch begins, so that nothing has to be read twice after a failure or a stop.
    fn move_on(&mut self, next: ListPlace) {
        self.from = Some(next.clone());
        if let Some(shared) = self.shared.upgrade().filter(|_| !self.keep_rest) {
            let mut listing = shared.listing.lock();
            if listing.number == self.number && listing.running {
                listing.rest = Some(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dir::model::PUBLISH_EVERY,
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
    fn names_of_types_are_kept_for_the_next_folder() {
        let test = open(1, |disk| disk.add_file(&at(r"C:\f\a.TXT"), [0]));
        let name = |snapshot: &Snapshot| {
            let of = |t: &&FileType| &*t.extension == "txt";
            snapshot.types().iter().find(of).map(|t| t.name.to_string())
        };
        assert_eq!(name(&test.done()).as_deref(), Some("TXT File"));
        let answer = vec![("txt".into(), "Text Document".into())];
        let types = test.engine.type_names();
        assert!(types.learn(types.round(), &answer));
        while test.woken.try_recv().is_ok() {}
        let asked = Instant::now();
        test.dir.set_type_names(answer.clone());
        test.until("the name is there", |s| {
            name(s).as_deref() == Some("Text Document")
        });
        assert!(
            asked.elapsed() < PUBLISH_EVERY,
            "a new type waits for nothing"
        );

        // The first rows of the next folder have it, and nothing more is published for it.
        let next = || {
            let (tx, woken) = channel();
            let notify = move || _ = tx.send(Instant::now());
            let options = ViewOptions::default();
            let dir = test.engine.open(at(r"C:\f"), options, notify);
            woken.recv_timeout(WAIT).expect("it has rows");
            dir
        };
        assert_eq!(name(&next().snapshot()).as_deref(), Some("Text Document"));

        // An answer to a question from before does not come in again.
        let before = types.round();
        types.forget();
        assert!(!types.learn(before, &answer));
        assert_eq!(name(&next().snapshot()).as_deref(), Some("TXT File"));
    }

    #[test]
    fn a_folder_gets_the_spelling_of_the_disk() {
        let test = open(3, |_| {});
        test.done();
        assert!(!test.dir.respell(&at(r"D:\F")), "that is another place");
        assert_eq!(test.dir.location(), &at(r"C:\f"));
        assert!(test.dir.respell(&at(r"C:\F")));
        assert_eq!(test.dir.location(), &at(r"C:\F"));
        assert!(!test.dir.respell(&at(r"C:\f")), "only once");
        let now = test.until("it is spelled", |s| s.location() == &at(r"C:\F"));
        let first = now.slot(0).and_then(|slot| now.location_of(slot));
        assert_eq!(first, Some(at(r"C:\F\0")));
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
    fn a_snapshot_from_before_a_refresh_is_not_up_to_date() {
        let test = open(20, |_| {});
        let before = test.done();
        assert!(test.dir.is_up_to_date(&before));
        let gate = test.disk.stall(Op::List, 1);
        test.dir.refresh();
        assert!(!test.dir.is_up_to_date(&before));
        let news = Entry::file("news", 1);
        test.dir.apply(vec![Change::Added(news)]);
        let meanwhile = test.until("news", |s| s.len() == 21);
        assert!(!test.dir.is_up_to_date(&meanwhile));
        drop(gate);
        let after = test.until("read", |s| test.dir.is_up_to_date(s));
        assert_eq!(after.state(), &LoadState::Done);
        assert!(!test.dir.is_up_to_date(&before), "not the old ones");
        assert!(!test.dir.is_up_to_date(&meanwhile));

        let gate = test.disk.stall(Op::List, 1);
        test.dir.refresh();
        test.dir.stop();
        let stopped = test.until("stopped", |s| test.dir.is_up_to_date(s));
        assert_eq!(stopped.state(), &LoadState::Stopped);
        drop(gate);
    }

    #[test]
    fn a_folder_that_was_left_is_not_read_again() {
        let test = open(20, |_| {});
        test.done();
        let asked = |test: &Test| (test.disk.calls(Op::List), test.disk.calls(Op::Stat));
        let before = asked(&test);
        test.disk.add_file(&at(r"C:\f\news"), [0]);
        test.dir.notice(vec![Notice::Rescan]);
        test.dir.leave();
        // A watcher may still say something while it is being ended.
        test.dir.notice(vec![Notice::Rescan]);
        test.dir.notice(vec![Notice::Added("news".into())]);
        thread::sleep(RESCAN_EVERY + Duration::from_millis(200));
        assert_eq!(asked(&test), before);
        test.dir.refresh();
        test.until("read again", |s| s.len() == 21);
        // From here on it hears again.
        test.disk.add_file(&at(r"C:\f\more"), [0]);
        test.dir.notice(vec![Notice::Added("more".into())]);
        test.until("the notice", |s| s.len() == 22);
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
        assert_eq!(test.disk.calls(Op::Stat), 6, "one per name");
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
    fn our_own_changes_show_while_the_folder_loads() {
        let mut gate = None;
        let test = open(25, |disk| gate = Some(disk.stall(Op::Batch, 2)));
        test.until("rows", |s| !s.is_empty());
        test.dir
            .apply(vec![Change::Added(Entry::folder("New folder"))]);
        let now = test.until("the folder", |s| s.find("new folder".into()) == Some(0));
        assert_eq!((now.len(), now.state()), (11, &LoadState::Loading));
        drop(gate);
        assert_eq!(test.done().len(), 26);
    }

    #[test]
    fn a_program_that_saves_does_not_lose_the_selection() {
        let test = open(3, |_| {});
        let slot = test.done().slot(1).unwrap();
        let file = at(r"C:\f\1");
        // It deletes the file, and a while later there is a new one.
        test.disk.delete(&file).unwrap();
        test.dir.notice(vec![Notice::Removed("1".into())]);
        thread::sleep(GRACE / 3);
        assert_eq!(test.dir.snapshot().len(), 3, "nothing happens yet");
        test.disk.add_file(&file, [0; 50]);
        test.dir.notice(vec![Notice::Added("1".into())]);
        let saved = test.until("saved", |s| s.item(slot).and_then(|i| i.size) == Some(50));
        assert_eq!((saved.len(), saved.slot(1)), (3, Some(slot)));
        thread::sleep(GRACE + PUBLISH_EVERY);
        assert_eq!(test.dir.snapshot().slot(1), Some(slot));
        // One that is really gone goes.
        test.disk.delete(&file).unwrap();
        test.dir.notice(vec![Notice::Removed("1".into())]);
        assert_eq!(names(&test.until("gone", |s| s.len() == 2)), ["0", "2"]);
    }

    #[test]
    fn closing_ends_the_questions_about_notices() {
        let mut gate = None;
        let test = open(20, |disk| gate = Some(disk.stall(Op::Stat, 3)));
        test.done();
        let modified = |i: usize| Notice::Modified(i.to_string().into());
        test.dir.notice((0..20).map(modified).collect());
        gate.as_ref().unwrap().wait();
        // The server is gone, and a busy program goes on. Each file waits once, not a thousand times.
        for i in 0..5000 {
            test.dir.notice(vec![modified(i % 4)]);
        }
        assert_eq!(test.disk.calls(Op::Stat), 3);
        let weak = test.dir.downgrade();
        let Test { disk, dir, .. } = test;
        drop(dir);
        assert!(weak.upgrade().is_none(), "nothing keeps it open");
        drop(gate);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(disk.calls(Op::Stat), 3);
    }

    #[test]
    fn a_busy_folder_asks_once_per_round() {
        let mut gate = None;
        let test = open(5, |disk| gate = Some(disk.stall(Op::Stat, 1)));
        test.done();
        test.dir.notice(vec![Notice::Modified("0".into())]);
        gate.as_ref().unwrap().wait();
        for i in 0..5000 {
            test.dir
                .notice(vec![Notice::Modified((i % 4).to_string().into())]);
        }
        test.disk.add_file(&at(r"C:\f\3"), [0; 9]);
        drop(gate);
        test.until("the news", |s| s.row(3).and_then(|r| r.size) == Some(9));
        assert_eq!(test.disk.calls(Op::Stat), 1 + 4);
        assert_eq!(test.disk.calls(Op::List), 1);
    }

    #[test]
    fn esc_in_a_quiet_folder_does_not_stop_the_planned_rescan() {
        let test = open(5, |_| {});
        test.done();
        test.disk.add_file(&at(r"C:\f\new"), []);
        test.dir.notice(vec![Notice::Rescan]);
        test.dir.stop();
        test.until("new", |s| s.len() == 6);
        assert_eq!(test.done().state(), &LoadState::Done);
    }

    /// A folder like a prefix in S3: at most `limit` items without asking.
    fn open_large(files: usize, limit: u32, prepare: impl FnOnce(&MemBackend)) -> Test {
        open(files, |disk| {
            disk.set_caps(Caps {
                list_limit: Some(limit),
                ..disk.caps()
            });
            prepare(disk);
        })
    }

    #[test]
    fn a_very_large_folder_loads_in_parts() {
        let test = open_large(95, 30, |_| {});
        let partial = |len| move |s: &Snapshot| s.state() == &LoadState::Partial && s.len() == len;
        let first = test.until("the first part", partial(30));
        test.quiet();
        assert_eq!(test.disk.calls(Op::Batch), 3, "no more than was asked for");
        let slot = first.slot(3).unwrap();
        // Scrolling calls it over and over.
        (0..5).for_each(|_| test.dir.load_more());
        test.until("the second part", partial(60));

        // F5 reads as much as there was, and keeps what is known.
        test.disk.add_file(&at(r"C:\f\00"), []);
        test.dir.refresh();
        let again = test.until("the same again", |s| {
            s.state() == &LoadState::Partial && s.find("00".into()).is_some()
        });
        assert_eq!(again.len(), 60);
        assert_eq!(
            again.item(slot).unwrap().name,
            first.item(slot).unwrap().name
        );

        test.dir.load_all();
        assert_eq!(test.done().len(), 96);
        let batches = test.disk.calls(Op::Batch);
        test.dir.load_more();
        test.dir.load_all();
        test.quiet();
        assert_eq!(test.disk.calls(Op::Batch), batches, "that was all");
    }

    #[test]
    fn a_large_folder_goes_on_where_it_stopped() {
        let mut gate = None;
        let test = open_large(95, 30, |disk| {
            disk.fail(Op::Batch, 3, ErrorKind::Offline);
            gate = Some(disk.stall(Op::Batch, 6));
        });
        let failed = test.until("failed", |s| matches!(s.state(), LoadState::Failed(_)));
        assert_eq!(failed.len(), 20);
        test.dir.load_all();
        test.until("the second stop", |s| s.len() == 40);
        test.dir.stop();
        let stopped = test.until("stopped", |s| s.state() == &LoadState::Stopped);
        assert_eq!(stopped.len(), 40);
        test.dir.load_all();
        let all = test.done();
        assert_eq!((all.len(), all.total()), (95, 95));
        drop(gate); // the call that was stuck all the time
        test.quiet();
        assert_eq!(
            all.slots()[..].iter().map(|s| s.index()).max(),
            Some(94),
            "nothing came twice"
        );
    }

    #[test]
    fn a_failed_refresh_leaves_the_part_that_was_there() {
        let test = open_large(95, 30, |disk| disk.fail(Op::Batch, 5, ErrorKind::Offline));
        test.until("partial", |s| s.state() == &LoadState::Partial);
        test.dir.refresh();
        let failed = test.until("failed", |s| matches!(s.state(), LoadState::Failed(_)));
        assert_eq!(failed.len(), 30);
        test.dir.load_all();
        let all = test.done();
        assert_eq!(all.len(), 95);
        assert_eq!(
            all.slots()[..].iter().map(|s| s.index()).max(),
            Some(94),
            "nothing came twice"
        );
    }

    #[test]
    fn bugs_do_not_leave_a_folder_loading_for_ever() {
        let test = open(95, |disk| disk.panic(Op::Batch, 3));
        let failed = test.until("failed", |s| matches!(s.state(), LoadState::Failed(_)));
        assert_eq!(failed.len(), 20);
        test.dir.refresh();
        assert_eq!(test.done().len(), 95);

        // One in the callback, which belongs to somebody else.
        let (tx, calls) = channel();
        let dir = test
            .engine
            .open(at(r"C:\f"), ViewOptions::default(), move || {
                tx.send(()).unwrap();
                panic!("a bug in the callback");
            });
        let start = Instant::now();
        while dir.snapshot().state() != &LoadState::Done {
            assert!(start.elapsed() < WAIT);
            _ = calls.recv_timeout(Duration::from_millis(10));
        }
        dir.apply(vec![Change::Added(Entry::file("later", 1))]);
        while dir.snapshot().len() != 96 {
            assert!(start.elapsed() < WAIT);
            _ = calls.recv_timeout(Duration::from_millis(10));
        }
    }

    /// Takes a while for every name, like a folder a hundred times as large.
    struct SlowKeyer;

    impl SortKeyer for SlowKeyer {
        fn push_key(&self, name: crate::NameRef<'_>, out: &mut Vec<u8>) {
            if name.as_bytes().starts_with(b"slow") {
                thread::sleep(Duration::from_millis(1));
            }
            NaturalKeyer.push_key(name, out);
        }
    }

    #[test]
    fn a_large_folder_does_not_hold_up_another() {
        let test = open(5, |disk| {
            (0..1000).for_each(|i| disk.add_file(&at(&format!(r"C:\large\slow {i}")), []));
            disk.set_batch(1000);
        });
        let engine = DirEngine::new(test.engine.0.backends.clone(), Arc::new(SlowKeyer));
        let large = engine.open(at(r"C:\large"), ViewOptions::default(), || {});
        thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        let small = engine.open(at(r"C:\f"), ViewOptions::default(), || {});
        while small.snapshot().len() < 5 {
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            start.elapsed() < Duration::from_millis(300),
            "{:?}",
            start.elapsed()
        );
        assert!(large.snapshot().is_empty(), "that one is still sorting");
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
        let caps = test.disk.caps();
        let results = test
            .engine
            .collect(Location::Home, caps, ViewOptions::default(), || {});
        let (one, two) = (Arc::new(at(r"C:\1")), Arc::new(at(r"C:\2")));
        results.push(one.clone(), vec![Entry::file("b", 1), Entry::file("a", 2)]);
        results.push(two.clone(), vec![Entry::file("a", 3)]);
        results.finish(Ok(()));
        let until = |fits: &dyn Fn(&Snapshot) -> bool| {
            let start = Instant::now();
            loop {
                let now = results.snapshot();
                if fits(&now) {
                    return now;
                }
                assert!(start.elapsed() < WAIT);
                thread::yield_now();
            }
        };
        let done = until(&|s| matches!(s.state(), LoadState::Done));
        let rows = |s: &Snapshot| -> Vec<_> {
            let rows = s.slots().iter();
            rows.map(|&slot| (slot.index(), s.location_of(slot).unwrap().to_string()))
                .collect()
        };
        let row = |index, at: &str| (index, at.to_owned());
        let expected = [row(1, r"C:\1\a"), row(2, r"C:\2\a"), row(0, r"C:\1\b")];
        assert_eq!(rows(&done), expected);
        assert_eq!(done.caps(), Some(caps));

        // One operation is told to everybody. Each takes what concerns it.
        for dir in [&test.dir, &results] {
            let gone = vec![Change::Removed("a".into(), None)];
            dir.apply_in(&two, gone);
            dir.apply_in(&at(r"c:\F"), vec![Change::Added(Entry::file("new", 1))]);
        }
        assert_eq!(
            rows(&until(&|s| s.len() == 2)),
            [expected[0].clone(), expected[2].clone()]
        );
        assert_eq!(names(&test.until("new", |s| !s.is_empty())), ["new"]);
        // Nothing here has a folder to ask.
        results.notice(vec![Notice::Removed("b".into()), Notice::Rescan]);
        results.refresh();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(results.snapshot().len(), 2);
    }
}
