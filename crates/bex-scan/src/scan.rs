//! A scan of one place, which fills a [`Tree`] while it runs and keeps it up to date afterwards.
//!
//! ```text
//! bex-scan-1..8: take a folder, list it, put its folders on the pile ──listings──► bex-scan: owns the tree
//!                                                                                      │ at most twice a second
//!                                                              Scan::tree ◄── Arc<Tree> ──► notify ──► UI
//! ```

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Weak,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::Backends,
    entry::{Entry, Time},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::Location,
    worker::Worker,
};
use bex_platform::{DriveKind, Places, VolumeInfo};
use crossbeam_channel::{Receiver, Sender, bounded, never, select, unbounded};
use hashbrown::HashMap;
use parking_lot::Mutex;

use crate::{
    category::Region,
    source::{Source, can_enter, on_disk},
    tree::{FolderState, Listing, NO_TICKET, NodeId, Reading, Tree},
    walk::{Visit, Walk},
};

/// The first tree is published when this much is there to see, or everything.
const FIRST_AFTER: Duration = Duration::from_millis(100);
/// Then a new one this often: the map redraws at most twice a second (ux-spec.md, section 17).
const PUBLISH_EVERY: Duration = Duration::from_millis(500);
/// Listings that wait for the tree. More would only take memory.
const WAITING_LISTINGS: usize = 1024;
/// How long a stopped scan waits for folders that are being read. Longer ones are on a server that is gone.
const STOP_WAIT: Duration = Duration::from_millis(250);
/// Folders with more items than this are counted in [`Status`] while they are read, not only when they are complete.
const LONG_LISTING: usize = 5_000;

/// What a scan is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The first scan is running.
    Scanning,
    /// There is a complete tree, and all or part of it is being read again.
    Updating,
    /// Everything has been read.
    Done,
    /// [`Scan::stop`] was called. What was found is there.
    Stopped,
    /// The place itself can't be read. After an earlier success the old tree is still there.
    Failed(Error),
}

/// How far a scan is. For the headline: "Scanning Local Disk (C:)…", "412,000 files, 168 GB so far".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// What is going on.
    pub phase: Phase,
    /// Found so far, folders that are being read included. In the end the same as [`Tree::total`].
    pub found: crate::Usage,
    /// Folders that couldn't be read. [`Tree::unreadable`] names them.
    pub unreadable: usize,
    /// When the last complete reading of everything began, or the first one if it hasn't ended well. For "Scanned
    /// yesterday at 4:12 PM. Updating…": an update changes it when it is done.
    pub started: Time,
    /// How long that took, or has been taking so far.
    pub took: Duration,
    /// Room on the drive when the scan ended. `None` for places that aren't on one, or that don't say.
    pub volume: Option<VolumeInfo>,
}

impl Status {
    /// Bytes in use on the drive that the tree doesn't account for, if the whole drive was scanned.
    ///
    /// Not only the folders that couldn't be read: also what the file system needs for itself, such as the table of all
    /// files, and streams besides the main one.
    pub fn unaccounted(&self, root: &Location) -> Option<u64> {
        let volume = self.volume.as_ref()?;
        root.local()?
            .is_root()
            .then(|| (volume.total - volume.free).saturating_sub(self.found.on_disk))
    }
}

/// A complete scan, to show at once when somebody comes back to the place. See [`Scan::saved`] and [`Scan::resume`].
#[derive(Clone)]
pub struct Saved {
    /// What was found.
    pub tree: Arc<Tree>,
    /// When.
    pub started: Time,
    /// How long it took.
    pub took: Duration,
}

impl Saved {
    /// Writes it to a file: about 45 bytes for each file and folder of the place. Blocks. Fails for places whose name is
    /// not valid text.
    pub fn write(&self, to: impl std::io::Write) -> Result<()> {
        let took = u64::try_from(self.took.as_millis()).unwrap_or(0);
        self.tree.save(self.started, took, to)
    }

    /// Reads it. Blocks. A damaged file is an error and never anything worse. Look at [`Tree::root`] for the place.
    pub fn read(from: impl std::io::Read) -> Result<Self> {
        let (tree, started, took) = Tree::load(from)?;
        Ok(Self {
            tree: Arc::new(tree),
            started,
            took: Duration::from_millis(took),
        })
    }
}

type Notify = Arc<dyn Fn() + Send + Sync>;

/// The scan of one place, and its result. A Storage tab holds one.
///
/// Every method returns at once and can be called on the main thread. Dropping it stops everything. It also frees the
/// tree, on a thread of its own, since that takes milliseconds for a large drive. For that to work it has to have the
/// last one: whoever keeps a [`tree`](Self::tree) should drop that first, or on another thread.
///
/// ```no_run
/// # use bex_core::{backend::Backends, location::Location};
/// # use bex_platform::Services;
/// # use bex_scan::{Overview, Scan, Show, NodeId, map::{MapStyle, Rect}};
/// # let (backends, services) = (Backends::new(), Services::new());
/// let place = Location::parse(r"C:\").unwrap();
/// let scan = Scan::start(&backends, services.places, place, || { /* send to a channel the UI waits on */ });
/// // When woken, on a worker thread:
/// let tree = scan.tree();
/// let overview = Overview::new(&tree, NodeId::ROOT, &Show::default());
/// // On the main thread, on every resize:
/// let tiles = overview.layout(Rect::new(0.0, 0.0, 850.0, 640.0), &MapStyle::default());
/// ```
pub struct Scan(Arc<Shared>);

struct Shared {
    root: Location,
    backends: Backends,
    places: Arc<dyn Places>,
    notify: Notify,
    tree: Mutex<Arc<Tree>>,
    status: Mutex<State>,
    commands: (Sender<Command>, Receiver<Command>),
    worker: Worker,
    /// Of the reading that runs.
    cancel: Mutex<Cancel>,
    /// Kept from the last scan of everything, so that following a change doesn't ask Windows about the drive each time.
    source: Mutex<Option<(Source, bool)>>,
}

struct State {
    status: Status,
    /// When the running scan of everything began.
    since: Option<(Instant, Time)>,
    /// Counted in folders that are not complete yet.
    partial: Counted,
    /// Everything has been read once.
    complete: bool,
}

/// Items and bytes in a listing that isn't in the tree yet.
#[derive(Clone, Copy, Default)]
struct Counted {
    files: u32,
    size: u64,
    on_disk: u64,
}

enum Command {
    /// Read folders again. Only themselves, or with everything below.
    Read {
        folders: Vec<Location>,
        deep: bool,
    },
    Remove(Vec<NodeId>, u32),
    RemovePlaces(Arc<[Location]>),
    /// Only wakes the thread. The flag says what to do.
    Stop,
}

impl Scan {
    /// Starts to scan a drive, a folder, a share, or a bucket or prefix in S3.
    ///
    /// `notify` is called on the `bex-scan` thread whenever there is a new [`tree`](Self::tree) or another
    /// [phase](Status::phase): after 100 ms, then every 500 ms, and at the end. It must only wake the UI.
    pub fn start(
        backends: &Backends,
        places: Arc<dyn Places>,
        root: Location,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let status = Status {
            phase: Phase::Scanning,
            found: Default::default(),
            unreadable: 0,
            started: Time::now(),
            took: Duration::ZERO,
            volume: None,
        };
        Self::begin(backends, places, Tree::new(root), status, Arc::new(notify))
    }

    /// Goes on from an earlier scan. Its tree is there at once, and the place is read again behind it:
    /// [`Phase::Updating`], and [`Status::started`] says from when the tree is until that is done.
    pub fn resume(
        backends: &Backends,
        places: Arc<dyn Places>,
        saved: Saved,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let status = Status {
            phase: Phase::Updating,
            found: saved.tree.total(),
            unreadable: saved.tree.unreadable().len(),
            started: saved.started,
            took: saved.took,
            volume: None,
        };
        let tree = Arc::unwrap_or_clone(saved.tree);
        Self::begin(backends, places, tree, status, Arc::new(notify))
    }

    fn begin(
        backends: &Backends,
        places: Arc<dyn Places>,
        tree: Tree,
        status: Status,
        notify: Notify,
    ) -> Self {
        let scan = Self(Arc::new(Shared {
            root: tree.root().clone(),
            tree: Mutex::new(Arc::new(tree)),
            backends: backends.clone(),
            places,
            notify,
            status: Mutex::new(State {
                since: Some((Instant::now(), status.started)),
                partial: Counted::default(),
                complete: status.phase == Phase::Updating,
                status,
            }),
            commands: unbounded(),
            worker: Worker::new("bex-scan"),
            cancel: Mutex::default(),
            source: Mutex::default(),
        }));
        scan.rescan();
        scan
    }

    /// The place that is scanned.
    pub fn root(&self) -> &Location {
        &self.0.root
    }

    /// The newest tree. While the first scan runs it is incomplete, and complete afterwards. Before anything was found
    /// it has only its top.
    pub fn tree(&self) -> Arc<Tree> {
        self.0.tree.lock().clone()
    }

    /// The tree as it is, to be kept in a file for the next visit. `None` as long as not everything was read once.
    pub fn saved(&self) -> Option<Saved> {
        let state = self.0.status.lock();
        let (started, took) = (state.status.started, state.status.took);
        let complete = state.complete;
        drop(state);
        complete.then(|| Saved {
            tree: self.tree(),
            started,
            took,
        })
    }

    /// How far it is. Changes more often than `notify` says: read it ten times a second while it is on screen.
    pub fn status(&self) -> Status {
        let state = self.0.status.lock();
        let mut status = state.status.clone();
        let Counted {
            files,
            size,
            on_disk,
        } = state.partial;
        status.found.files += files;
        status.found.size += size;
        status.found.on_disk += on_disk;
        if let Some((since, _)) = state.since.filter(|_| !state.complete) {
            status.took = since.elapsed();
        }
        status
    }

    /// Stops reading. What was found stays, and [`Phase::Stopped`] follows within a quarter of a second.
    pub fn stop(&self) {
        self.0.cancel.lock().cancel();
        let _ = self.0.commands.0.send(Command::Stop);
    }

    /// Reads everything again: F5. The tree stays as it is until something turns out to be different.
    pub fn rescan(&self) {
        self.read(vec![self.0.root.clone()], true);
    }

    /// Reads one folder again, with everything below it.
    pub fn rescan_folder(&self, folder: Location) {
        self.read(vec![folder], true);
    }

    /// Reads folders again without looking into the folders they contained before. New ones are read completely. For
    /// what a watcher reports, for undoing a deletion, and for the target of a move: cheap, a listing for each.
    ///
    /// A folder that isn't known is found by reading the nearest one above it that is. Folders outside of the place are
    /// skipped.
    pub fn refresh(&self, folders: Vec<Location>) {
        self.read(folders, false);
    }

    fn read(&self, folders: Vec<Location>, deep: bool) {
        self.0.send(Command::Read { folders, deep });
    }

    /// Takes items out of the tree right away, because they were just deleted. `tree` is the one the numbers are from.
    /// To put them back after an undo, [`refresh`](Self::refresh) their folder.
    pub fn remove(&self, tree: &Tree, items: Vec<NodeId>) {
        self.0.send(Command::Remove(items, tree.generation()));
    }

    /// The same for whoever knows only where the items were. Places that aren't in the tree are skipped, and it doesn't
    /// matter how many there are: they are looked up on the `bex-scan` thread.
    pub fn remove_places(&self, places: Arc<[Location]>) {
        self.0.send(Command::RemovePlaces(places));
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.stop();
        let nothing = Arc::new(Tree::blank(Arc::new(self.0.root.clone())));
        let tree = std::mem::replace(&mut *self.0.tree.lock(), nothing);
        self.0.worker.post(move || drop(tree));
    }
}

impl Shared {
    fn send(self: &Arc<Self>, command: Command) {
        let _ = self.commands.0.send(command);
        let (shared, commands) = (Arc::downgrade(self), self.commands.1.clone());
        // If a scan is running, it reads the command itself and this one finds nothing.
        self.worker.post(move || serve(&shared, &commands));
    }

    /// A copy of the tree to change. `None` when the last [`Scan`] is just being dropped and took it away.
    fn last_tree(&self) -> Option<Tree> {
        let tree = Tree::clone(&self.tree.lock());
        (!tree.is_blank()).then_some(tree)
    }

    fn publish(&self, tree: &Tree) {
        let new = Arc::new(tree.clone());
        {
            let mut state = self.status.lock();
            state.status.found = tree.total();
            state.status.unreadable = tree.unreadable().len();
        }
        let old = std::mem::replace(&mut *self.tree.lock(), new);
        drop(old); // outside the lock: freeing a large tree takes a moment
        (self.notify)();
    }

    /// After something was taken out while no scan runs.
    fn publish_what_is_left(&self, mut tree: Tree) {
        tree.settle_links(&mut |_| None); // the names agree since they were settled last
        self.look_at_volume();
        self.publish(&tree);
    }

    /// The source of listings, and whether the numbers of its files are those of NTFS itself.
    fn source(&self, whole: bool) -> Result<(Source, bool)> {
        let known = self.source.lock().clone();
        if let Some(known) = known.filter(|_| !whole) {
            return Ok(known);
        }
        let source = Source::find(&self.backends, &self.root)?;
        let ids_are_records = source.is_disk() && is_ntfs(self);
        let new = (source, ids_are_records);
        *self.source.lock() = Some(new.clone());
        Ok(new)
    }

    fn look_at_volume(&self) {
        let path = self.root.local();
        let volume = path.and_then(|path| self.places.volume_info(path).ok());
        self.status.lock().status.volume = volume;
    }
}

/// Works off commands. Runs on `bex-scan`, one at a time.
fn serve(shared: &Weak<Shared>, commands: &Receiver<Command>) {
    let mut later = Vec::new();
    loop {
        let next = if later.is_empty() {
            commands.try_recv().ok()
        } else {
            Some(later.remove(0))
        };
        let (Some(command), Some(owner)) = (next, shared.upgrade()) else {
            return;
        };
        match command {
            Command::Stop => {}
            Command::Remove(items, generation) => {
                let Some(mut tree) = owner.last_tree() else {
                    return;
                };
                if remove(&mut tree, &items, generation) {
                    owner.publish_what_is_left(tree);
                }
            }
            Command::RemovePlaces(places) => {
                let Some(mut tree) = owner.last_tree() else {
                    return;
                };
                if remove_places(&mut tree, &places) {
                    owner.publish_what_is_left(tree);
                }
            }
            Command::Read { folders, deep } => {
                read(shared, owner, commands, folders, deep, &mut later);
            }
        }
    }
}

fn read(
    shared: &Weak<Shared>,
    owner: Arc<Shared>,
    commands: &Receiver<Command>,
    mut folders: Vec<Location>,
    deep: bool,
    later: &mut Vec<Command>,
) {
    folders.retain(|folder| folder.names_below(&owner.root).is_some());
    if folders.is_empty() {
        return; // something changed, but not here
    }
    let Some(tree) = owner.last_tree() else {
        return;
    };
    let cancel = Cancel::new();
    *owner.cancel.lock() = cancel.clone();
    let whole = deep && folders.contains(&owner.root);
    let before = {
        let mut state = owner.status.lock();
        let before = state.status.phase.clone();
        if whole {
            let now = Time::now();
            state.since = Some((Instant::now(), now));
            if !state.complete {
                state.status.started = now;
            }
        }
        // What follows a watcher happens in silence.
        if deep {
            state.status.phase = if state.complete {
                Phase::Updating
            } else {
                Phase::Scanning
            };
        }
        before
    };
    if deep && before != Phase::Scanning {
        (owner.notify)();
    }
    let session = Session::begin(&owner, tree, cancel.clone(), whole);
    // The scan ends when the last `Scan` is dropped, so it must not hold one.
    drop(owner);
    let end = session.map(|session| session.run(shared, commands, folders, deep, later));
    // Threads that still work do so for folders that were removed meanwhile.
    cancel.cancel();

    let Some(owner) = shared.upgrade() else {
        return;
    };
    let phase = match end {
        Err(e) | Ok(End::Failed(e)) => Phase::Failed(e),
        Ok(End::Done | End::Stopped) if !deep => before,
        Ok(End::Stopped) => Phase::Stopped,
        // Reading a part doesn't complete a scan that was stopped.
        Ok(End::Done) if !whole && !owner.status.lock().complete => Phase::Stopped,
        Ok(End::Done) => Phase::Done,
    };
    owner.look_at_volume();
    {
        let mut state = owner.status.lock();
        if let Some((since, started)) = state.since.take()
            && (phase == Phase::Done || !state.complete)
        {
            (state.status.started, state.status.took) = (started, since.elapsed());
        }
        state.complete |= whole && phase == Phase::Done;
        state.status.phase = phase;
        state.partial = Counted::default();
    }
    (owner.notify)();
}

/// Puts a request aside until the running one is done. Those that follow a watcher can be many, and become one.
fn queue(later: &mut Vec<Command>, new: Vec<Location>, now_deep: bool) {
    if let Some(Command::Read { folders, deep }) = later.last_mut()
        && *deep == now_deep
    {
        folders.extend(new);
    } else {
        later.push(Command::Read {
            folders: new,
            deep: now_deep,
        });
    }
}

fn remove(tree: &mut Tree, items: &[NodeId], generation: u32) -> bool {
    if generation != tree.generation() {
        return false;
    }
    let mut changed = false;
    for item in items {
        changed |= tree.remove(*item);
    }
    changed
}

fn remove_places(tree: &mut Tree, places: &[Location]) -> bool {
    let items = tree.find_all(places);
    let generation = tree.generation();
    remove(tree, &items, generation)
}

/// A folder to read.
struct Job {
    at: Location,
    region: Region,
    ticket: u32,
    /// Whether to go on with the folders in it.
    deep: bool,
}

/// A folder that was read.
struct Event {
    ticket: u32,
    listing: Listing,
    result: Result<()>,
    /// What [`State::partial`] has of it.
    counted: Counted,
}

/// How a run ended.
enum End {
    Done,
    Stopped,
    Failed(Error),
}

/// One run of the threads.
struct Session {
    tree: Tree,
    reading: Reading,
    source: Source,
    walk: Walk<Job>,
    events: Receiver<Event>,
    tickets: Arc<AtomicU32>,
    cancel: Cancel,
    /// Folders that will be reported, by their tickets.
    expected: HashMap<u32, u32>,
    /// Folders that were reported before the one they are in.
    early: HashMap<u32, Event>,
    /// Jobs that haven't been reported.
    open: usize,
}

impl Session {
    fn begin(owner: &Arc<Shared>, tree: Tree, cancel: Cancel, whole: bool) -> Result<Self> {
        let (source, ids_are_records) = owner.source(whole)?;
        let (tx, events) = bounded(WAITING_LISTINGS);
        let tickets = Arc::new(AtomicU32::new(0));
        let threads = source.threads();
        let visitor = {
            let (cancel, tickets, shared) =
                (cancel.clone(), tickets.clone(), Arc::downgrade(owner));
            let source = source.clone();
            move || Reader {
                source: source.clone(),
                cancel: cancel.clone(),
                tickets: tickets.clone(),
                events: tx.clone(),
                shared: shared.clone(),
                buffer: Vec::new(),
            }
        };
        Ok(Self {
            reading: Reading::new(ids_are_records),
            tree,
            source,
            walk: Walk::new(
                "bex-scan",
                threads,
                |_| false,
                cancel.clone(),
                visitor,
                || {},
            ),
            events,
            tickets,
            cancel,
            expected: HashMap::new(),
            early: HashMap::new(),
            open: 0,
        })
    }

    /// Reads folders and what follows from them, and publishes the tree now and then.
    fn run(
        mut self,
        shared: &Weak<Shared>,
        commands: &Receiver<Command>,
        folders: Vec<Location>,
        deep: bool,
        later: &mut Vec<Command>,
    ) -> End {
        let mut asked = Vec::new();
        for folder in folders {
            // Not known: whatever led to it is new in the nearest folder that is.
            let (node, deep) = match self.tree.find_nearest(&folder) {
                Ok(node) => (node, deep),
                Err(Some(node)) => (node, false),
                Err(None) => continue,
            };
            // Files and links have nothing to read. They are part of what is above them.
            let above = self.tree.ancestors(node).next();
            let node = if self.tree.is_folder(node) {
                Some(node)
            } else {
                above
            };
            if let Some(number) = node.and_then(|node| self.tree.folder_number(node))
                && !asked.contains(&number)
            {
                asked.push(number);
                if let Err(e) = self.ask(&[number], deep) {
                    return End::Failed(e);
                }
            }
        }

        let mut failed = None;
        let mut changed = false;
        let mut publish_at = Instant::now() + FIRST_AFTER;
        while self.open > 0 && !self.cancel.is_cancelled() {
            // Without news there is nothing to publish and so nothing to wake up for.
            let timer = if changed {
                crossbeam_channel::at(publish_at)
            } else {
                never()
            };
            select! {
                recv(self.events) -> event => {
                    let Ok(event) = event else { break };
                    let counted = event.counted;
                    self.enter(event, &mut failed);
                    changed = true;
                    let Some(owner) = shared.upgrade() else { return End::Stopped };
                    let mut state = owner.status.lock();
                    state.status.found = self.tree.total();
                    state.partial.take(counted);
                }
                recv(commands) -> command => match command {
                    // Also what was asked for since, but not yet begun.
                    Ok(Command::Stop) | Err(_) => {
                        self.cancel.cancel();
                        later.clear();
                    }
                    Ok(Command::Remove(items, generation)) => {
                        if remove(&mut self.tree, &items, generation) {
                            (changed, publish_at) = (true, Instant::now());
                        }
                    }
                    Ok(Command::RemovePlaces(places)) => {
                        if remove_places(&mut self.tree, &places) {
                            (changed, publish_at) = (true, Instant::now());
                        }
                    }
                    Ok(Command::Read { folders, deep }) => queue(later, folders, deep),
                },
                recv(timer) -> _ => {}
            }
            if changed && Instant::now() >= publish_at {
                let Some(owner) = shared.upgrade() else {
                    return End::Stopped;
                };
                owner.publish(&self.tree);
                (changed, publish_at) = (false, Instant::now() + PUBLISH_EVERY);
            }
        }
        let stopped = self.cancel.is_cancelled();
        if stopped {
            self.take_what_is_ready(&mut failed);
        }
        if shared.strong_count() == 0 {
            return End::Stopped;
        }
        let source = &self.source;
        self.tree.settle_links(&mut |at| source.ask(at));
        if self.tree.is_worn() {
            self.tree = self.tree.compacted();
        }
        if let Some(owner) = shared.upgrade() {
            owner.publish(&self.tree);
        }
        match failed {
            Some(e) => End::Failed(e),
            None if stopped => End::Stopped,
            None => End::Done,
        }
    }

    /// Sends folders to the threads.
    fn ask(&mut self, folders: &[u32], deep: bool) -> Result<()> {
        let mut jobs = Vec::with_capacity(folders.len());
        for folder in folders {
            // Objects in S3 can have names that lead nowhere.
            let Some(at) = self.tree.location(self.tree.folder_node(*folder)) else {
                let state = FolderState::Unreadable(ErrorKind::Unsupported);
                self.tree.set_state(*folder, state);
                continue;
            };
            let ticket = self.tickets.fetch_add(1, Relaxed);
            self.expected.insert(ticket, *folder);
            self.open += 1;
            jobs.push(Job {
                at,
                region: self.tree.region(*folder),
                ticket,
                deep,
            });
        }
        self.walk.add(jobs)
    }

    /// Enters a listing, and the ones that were waiting for it.
    fn enter(&mut self, event: Event, failed: &mut Option<Error>) {
        let mut ready = vec![event];
        while let Some(event) = ready.pop() {
            let Some(folder) = self.expected.remove(&event.ticket) else {
                self.early.insert(event.ticket, event);
                continue;
            };
            self.open -= 1;
            let node = self.tree.folder_node(folder);
            if !self.tree.is_live(node) {
                continue; // deleted meanwhile
            }
            let known = self.tree.state(node) == FolderState::Read
                || self.tree.children(node).next().is_some();
            let state = match event.result {
                Ok(()) => FolderState::Read,
                Err(e) => {
                    let kind = e.kind();
                    let cancelled = e.is_cancelled();
                    if node == NodeId::ROOT && !cancelled {
                        *failed = Some(e);
                    } else if kind == ErrorKind::NotFound {
                        self.tree.remove(node); // since the folder it was in was read
                        continue;
                    }
                    let state = if cancelled {
                        FolderState::Waiting
                    } else {
                        FolderState::Unreadable(kind)
                    };
                    // A drive that is gone, or a reading that was stopped halfway, is no reason to forget what is known.
                    if known {
                        if !cancelled {
                            self.tree.set_state(folder, state);
                        }
                        continue;
                    }
                    state
                }
            };
            self.tree.set_state(folder, state);
            let applied = self.tree.apply(folder, &event.listing, &mut self.reading);
            self.open += applied.announced.len();
            for (ticket, folder) in applied.announced {
                self.expected.insert(ticket, folder);
                ready.extend(self.early.remove(&ticket));
            }
            if !applied.unknown.is_empty()
                && !self.cancel.is_cancelled()
                && let Err(e) = self.ask(&applied.unknown, true)
            {
                *failed = Some(e);
            }
        }
    }

    /// After a stop: folders that were just being read come in with what was found in them so far.
    fn take_what_is_ready(&mut self, failed: &mut Option<Error>) {
        let until = Instant::now() + STOP_WAIT;
        while Instant::now() < until {
            // Asked first: what a thread was busy with is in the channel when it no longer is.
            let busy = self.walk.is_busy();
            while let Ok(event) = self.events.try_recv() {
                self.enter(event, failed);
            }
            if !busy {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Whether the numbers of files on the scanned disk are those of NTFS itself.
fn is_ntfs(owner: &Shared) -> bool {
    let Some(path) = owner.root.local() else {
        return false;
    };
    let (root, places) = (path.root(), &owner.places);
    let local = places
        .drives()
        .iter()
        .any(|drive| drive.root.is_same(&root) && drive.kind != DriveKind::Network);
    local
        && places
            .volume_info(&root)
            .is_ok_and(|info| info.file_system == "NTFS")
}

/// A `bex-scan-n` thread.
struct Reader {
    source: Source,
    cancel: Cancel,
    tickets: Arc<AtomicU32>,
    events: Sender<Event>,
    shared: Weak<Shared>,
    buffer: Vec<u64>,
}

impl Visit<Job> for Reader {
    fn visit(&mut self, job: Job, found: &mut Vec<Job>) {
        let mut event = Event {
            ticket: job.ticket,
            listing: Listing::default(),
            result: Ok(()),
            counted: Counted::default(),
        };
        // Every job is reported, whatever happens: the scan ends when all have been.
        let work = AssertUnwindSafe(|| self.read(&job, &mut event, found));
        if catch_unwind(work).is_err() {
            found.clear();
            event.listing = Listing::default();
            event.result = Err(Error::other("reading the folder panicked"));
        }
        let _ = self.events.send(event); // nobody is there any more after a stop
    }
}

impl Reader {
    fn read(&mut self, job: &Job, event: &mut Event, found: &mut Vec<Job>) {
        let (listing, counted) = (&mut event.listing, &mut event.counted);
        let mut uncounted = Counted::default();
        let (shared, tickets) = (&self.shared, &self.tickets);
        let list = |entry: Entry| {
            let enter = can_enter(&entry);
            let item = listing.push(&entry, job.region);
            if enter
                && job.deep
                && let Some(at) = job.at.child(entry.name.as_ref(), entry.kind)
            {
                item.ticket = tickets.fetch_add(1, Relaxed);
                debug_assert_ne!(item.ticket, NO_TICKET);
                found.push(Job {
                    at,
                    region: job.region.below(entry.name.as_ref()),
                    ticket: item.ticket,
                    deep: true,
                });
            }
            uncounted.files += u32::from(!entry.kind.is_container());
            uncounted.size += entry.size;
            uncounted.on_disk += on_disk(&entry);
            // A prefix in S3 can hold a million objects and take minutes. The headline should move meanwhile.
            if listing.len().is_multiple_of(LONG_LISTING)
                && let Some(shared) = shared.upgrade()
            {
                let partial = &mut shared.status.lock().partial;
                for sum in [partial, &mut *counted] {
                    sum.files += uncounted.files;
                    sum.size += uncounted.size;
                    sum.on_disk += uncounted.on_disk;
                }
                uncounted = Counted::default();
            }
        };
        let mut list = list;
        event.result = self
            .source
            .list(&job.at, true, &mut self.buffer, &self.cancel, &mut list);
    }
}

impl Counted {
    fn take(&mut self, other: Counted) {
        self.files = self.files.saturating_sub(other.files);
        self.size = self.size.saturating_sub(other.size);
        self.on_disk = self.on_disk.saturating_sub(other.on_disk);
    }
}

#[cfg(test)]
mod tests;
