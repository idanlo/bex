//! Searching below the open folder (ux-spec.md, section 6). The results are a list of their own, from many folders, and
//! the folder waits behind it as the person left it.

mod walk;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    ops::ControlFlow,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    Entry, Location, Name,
    backend::Backend,
    dir::{Change, Fit, LoadState, Matcher, Snapshot, Sort, SortBy, ViewOptions, WeakDir},
    error::Result,
    job::Cancel,
};
use bex_settings::FolderView;
use bex_workbench::{SearchScope, SearchState, TabEvent};
use futures::channel::mpsc;
use gpui::{App, AppContext as _, Context, SharedString, Task, Window};
use parking_lot::{Condvar, Mutex};

use crate::{
    listing::{Check, Listing, Wake, next_wakes},
    messages::{Answer, Message},
    shared::Shared,
    tab::{FilesTab, view_options},
};
use walk::{Reading, Rest, Walk, folders_in};

/// Names that were read longer ago than this answer the next letter at once, and are then compared with the disk:
/// nobody watches all the folders below.
const FRESH: Duration = Duration::from_secs(1);
/// A walk that takes longer than this, as on a server, begins again with the next letter for the same reason. What it
/// knows so far shows at once.
const LONG: Duration = Duration::from_secs(3);
/// The names are kept for this long after the last letter. A search that only stands there keeps its results.
const KEPT_FOR: Duration = Duration::from_secs(60);
/// Nobody looks through more. The first letter of a word is in half of the names of a disk.
const MOST: usize = 100_000;

/// A search that shows its results instead of the folder.
pub(crate) struct Search {
    /// The folder, as the person left it.
    pub folder: Listing,
    /// It is still drawn, because nothing has been found so far and the search has only just begun.
    pub folder_shows: bool,
    word: Word,
    /// Reads the names, or has read them. One for all words, as long as what it knows is right.
    walk: Option<Walk>,
    /// The one before it, ended, while `walk` finds out what has changed since.
    before: Option<Walk>,
    /// Bex has changed something since the walk began.
    outdated: Cell<bool>,
    /// The folders in which Bex has changed something while the present word was still looked for.
    changed: RefCell<Vec<Location>>,
    /// Lets go of the names when nobody has typed for a while.
    forget: Option<Task<()>>,
}

/// What looks for the present word. It ends with this.
struct Word {
    cancel: Cancel,
    /// Where it waits for more names.
    waits_for: Weak<Reading>,
}

impl Drop for Word {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(reading) = self.waits_for.upgrade() {
            reading.wake_all();
        }
    }
}

impl Search {
    fn of(folder: Listing) -> Self {
        Self {
            folder,
            folder_shows: true,
            word: Word {
                cancel: Cancel::new(),
                waits_for: Weak::new(),
            },
            walk: None,
            before: None,
            outdated: Cell::new(false),
            changed: RefCell::default(),
            forget: None,
        }
    }

    /// Nothing is looked for any more, and nothing is known for the next word.
    pub(crate) fn stop(&mut self) {
        self.word.cancel.cancel();
        self.forget_names();
    }

    #[cfg(test)]
    pub(crate) fn keeps_names(&self) -> bool {
        self.walk.is_some() || self.before.is_some()
    }

    fn forget_names(&mut self) {
        (self.walk, self.before) = (None, None);
    }

    /// The names for the next word, and those from before that they are compared with. `anew`: nothing that is known
    /// counts.
    fn names(
        &mut self,
        anew: bool,
        options: &ViewOptions,
        start: impl FnOnce() -> Walk,
    ) -> (Option<Arc<Reading>>, Option<Arc<Reading>>) {
        let anew = anew || self.outdated.take();
        let known = self
            .walk
            .take()
            .filter(|walk| !anew && walk.is_for(options));
        match known {
            None => self.before = None,
            Some(walk) => {
                let standing = walk.standing();
                let is_old = match standing.since {
                    Some(since) => since.elapsed() >= FRESH,
                    None => standing.began.is_some_and(|b| b.elapsed() >= LONG),
                };
                if standing.complete {
                    self.before = None;
                }
                if !is_old {
                    self.walk = Some(walk);
                } else if self.before.is_none() {
                    // One that is there already knows more than one that isn't complete.
                    walk.end();
                    self.before = Some(walk);
                }
            }
        }
        let walk = self.walk.get_or_insert_with(start);
        let reading = |walk: &Walk| walk.reading().cloned();
        (reading(walk), self.before.as_ref().and_then(reading))
    }
}

/// What a search has to say besides its results.
#[derive(Default)]
pub(crate) struct Tally {
    found: AtomicUsize,
    /// Folders that could not be opened.
    unread: AtomicUsize,
    /// It ended at [`MOST`] results.
    full: AtomicBool,
}

impl FilesTab {
    /// Whether results are on the screen, and not the folder.
    pub(crate) fn shows_results(&self) -> bool {
        self.results.as_ref().is_some_and(|s| !s.folder_shows)
    }

    /// The list that is drawn. For a moment that is the one before.
    pub(crate) fn shown(&self) -> Option<&Listing> {
        let folder = self.results.as_ref().filter(|search| search.folder_shows);
        let folder = folder.map(|search| &search.folder);
        self.old.as_ref().or(folder).or(self.listing.as_ref())
    }

    pub(crate) fn shown_mut(&mut self) -> Option<&mut Listing> {
        let folder = self.results.as_mut().filter(|search| search.folder_shows);
        let folder = folder.map(|search| &mut search.folder);
        self.old.as_mut().or(folder).or(self.listing.as_mut())
    }

    /// The open folder, and results if there are any: everything that wants to hear what became of a file. The names
    /// that a search keeps don't hear it, so the next letter reads them again.
    pub(crate) fn listings(&self) -> impl Iterator<Item = &Listing> {
        if let Some(search) = &self.results {
            search.outdated.set(true);
        }
        let folder = self.results.iter().map(|search| &search.folder);
        self.listing.iter().chain(folder)
    }

    pub(crate) fn search_for(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        let query = query.filter(|query| !query.trim().is_empty());
        if query == self.search.as_deref() {
            return;
        }
        self.search = query.map(|query| query.to_owned().into());
        self.enters_results = false;
        self.search_again(false, cx);
    }

    /// Down or Enter in the search box, which is about to give the keyboard to the list.
    pub(crate) fn enter_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            return;
        }
        let tab = cx.weak_entity();
        // The box does it when this event is over, so this has to look after that. F3 comes here too and stays in the box.
        window.defer(cx, move |window, cx| {
            window.defer(cx, move |window, cx| {
                tab.update(cx, |tab, cx| {
                    if tab.focus_handle.is_focused(window) {
                        tab.enters_results = true;
                        tab.select_first_result(cx);
                    }
                })
                .ok();
            });
        });
    }

    /// Selects the first result when the keyboard has come from the search box, so that Enter opens it, and Delete, Copy
    /// and the menu key are about it. If nothing has been found so far, as soon as something is.
    pub(crate) fn select_first_result(&mut self, cx: &mut Context<Self>) {
        if !self.enters_results {
            return;
        }
        if self.listing.is_none() {
            self.enters_results = false;
            return self.choose_first_thing(cx);
        }
        let Some(listing) = self.ready() else {
            return;
        };
        let snapshot = &listing.snapshot;
        // Rows from before the last letter are no results.
        let filtered = Some(snapshot.view().filter.as_str()) == self.search.as_deref();
        if snapshot.is_empty() || !(filtered || listing.tally.is_some()) {
            return;
        }
        self.enters_results = false;
        self.change_selection(cx, |selection, snapshot| selection.select(snapshot, 0));
        self.show_row(0);
    }

    /// The open folder, also while results are shown. A search that began before the folder had answered knows nothing of
    /// what can be done there.
    pub(crate) fn folder(&self) -> Option<&Listing> {
        let behind = self.results.as_ref().map(|search| &search.folder);
        behind.or(self.listing.as_ref())
    }

    /// Bex has changed something in these folders. A search that is still running may have read them before that, or have
    /// told what an undo has changed back by now. So it looks at them again when it is done.
    pub(crate) fn changed_in(&self, folders: &[Location]) {
        let running = self.listing.as_ref().is_some_and(|l| !l.is_finished());
        if let Some(search) = self.results.as_ref().filter(|_| running) {
            search.changed.borrow_mut().extend_from_slice(folders);
        }
    }

    /// Looks again at what has changed while it was looking.
    fn look_at_the_changed(&self, cx: &App) {
        let finished = self.listing.as_ref().is_some_and(Listing::is_finished);
        if let Some(search) = self.results.as_ref().filter(|_| finished) {
            let mut folders = search.changed.take();
            let mut known = HashSet::new();
            folders.retain(|folder| known.insert(folder.folder_key()));
            self.find_again(&folders, cx);
        }
    }

    /// An undo has changed something in these folders. What it has put back is a result again, if it was one, and what it
    /// has taken away is none any more: nobody watches all the folders that results are in.
    pub(crate) fn find_again(&self, folders: &[Location], cx: &App) {
        let (Some(search), Some(listing)) = (&self.results, &self.listing) else {
            return;
        };
        let matcher = self.search.as_deref().and_then(Matcher::new);
        let done = listing.is_finished() && !listing.has_failed();
        let Some(matcher) = matcher.filter(|_| done) else {
            return;
        };
        let top = search.folder.location();
        let mut folders = folders.to_vec();
        folders.retain(|folder| folder.names_below(top).is_some());
        if folders.is_empty() {
            return;
        }
        let options = listing.snapshot.view().clone();
        let (dir, cancel) = (listing.dir.downgrade(), search.word.cancel.clone());
        let backends = Shared::of(cx).services.backends.clone();
        cx.background_spawn(async move {
            let (mut found, mut plain) = (Vec::new(), Vec::new());
            for folder in folders {
                // A result can have been given a name that nobody would find.
                let (mut here, mut names) = (Vec::new(), HashSet::new());
                let listed = backends.for_location(&folder).and_then(|backend| {
                    backend.list(&folder, &cancel, &mut |mut entries| {
                        entries.retain(|entry| !options.hides(entry.attrs));
                        names.extend(entries.iter().map(|entry| entry.name.clone()));
                        entries
                            .retain(|entry| matcher.fit(entry.name.as_ref(), &mut plain).is_some());
                        here.append(&mut entries);
                        ControlFlow::Continue(())
                    })
                });
                let names = listed.is_ok().then_some(names);
                if let Err(error) = listed {
                    log::debug!("not looked through again: {error}");
                }
                found.push((folder, here, names));
            }
            let Some(dir) = dir.upgrade().filter(|_| !cancel.is_cancelled()) else {
                return;
            };
            let shown = dir.snapshot();
            let slots = shown.slots().iter();
            let there: HashSet<String> = slots
                .filter_map(|&slot| Some(shown.location_of(slot)?.to_key()))
                .collect();
            for (folder, mut here, names) in found {
                if let Some(names) = names {
                    // Undoing a rename takes a name away, and so does undoing a copy.
                    let key = folder.folder_key();
                    let slots = shown.slots().iter();
                    let gone = slots.filter_map(|&slot| {
                        let is_here = shown.location_of(slot)?.parent()?.folder_key() == key;
                        let name = shown.item(slot).filter(|_| is_here)?.name.to_name();
                        (!names.contains(&name)).then_some(Change::Removed(name, None))
                    });
                    let gone: Vec<_> = gone.collect();
                    if !gone.is_empty() {
                        dir.apply_in(&folder, gone);
                    }
                }
                here.retain(|entry| {
                    let at = folder.child(&entry.name, entry.kind);
                    at.is_some_and(|at| !there.contains(&at.to_key()))
                });
                if !here.is_empty() {
                    dir.push(Arc::new(folder), here);
                }
            }
        })
        .detach();
    }

    /// Shows what the search box asks for, or the folder. `read_again`: also what is in the folder itself is read again.
    pub(crate) fn search_again(&mut self, read_again: bool, cx: &mut Context<Self>) {
        // In S3 it stays a filter: below a prefix can be millions of objects, and every thousand of them costs.
        let below = self.scope == SearchScope::Subfolders
            && matches!(self.place(), Location::Local(_) | Location::Archive { .. });
        match self.search.clone() {
            Some(query) if below => self.find_below(&query, read_again, cx),
            filter => {
                self.show_folder(cx);
                if let Some(listing) = &self.listing {
                    let options = view_options(&listing.view, filter.as_deref(), cx);
                    listing.dir.set_view(options);
                }
            }
        }
        cx.emit(TabEvent::Search);
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// Esc in the list. Returns whether something was searched for.
    pub(crate) fn end_search(&mut self, cx: &mut Context<Self>) -> bool {
        let searching = self.search.is_some();
        if searching {
            self.search_for(None, cx);
            cx.emit(TabEvent::Location); // the box asks for its text again
        }
        searching
    }

    /// Takes the results away. The folder is as it was, with what was selected in it.
    pub(crate) fn show_folder(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.results.take() else {
            return;
        };
        self.drop_old(cx);
        (self.renaming, self.expected, self.leaving) = (None, None, None);
        self.not_slow();
        if let Some(results) = self.listing.replace(search.folder) {
            results.discard(cx);
        }
        let check = self.listing.as_ref().map(|folder| folder.check);
        if check == Some(Check::Running) {
            self.follow_check(cx);
        }
    }

    fn find_below(&mut self, query: &str, read_again: bool, cx: &mut Context<Self>) {
        let Some(matcher) = Matcher::new(query) else {
            return;
        };
        let Some(before) = self.listing.take() else {
            return;
        };
        let mut view = None;
        let mut search = match self.results.take() {
            None => {
                self.drop_old(cx);
                Search::of(before)
            }
            Some(search) => {
                view = Some(before.view.clone());
                if self.old.is_none() && !before.snapshot.is_empty() {
                    before.dir.stop();
                    self.old = Some(before);
                } else {
                    before.discard(cx);
                }
                search
            }
        };
        (self.renaming, self.expected, self.leaving) = (None, None, None);
        search.word.cancel.cancel();
        let folder = &search.folder;
        if !folder.snapshot.view().filter.is_empty() {
            folder.dir.set_view(view_options(&folder.view, None, cx));
        }
        // The best first, until a header is clicked.
        let view = view.unwrap_or_else(|| FolderView {
            sort: Sort::new(SortBy::Arrival),
            group: None,
            group_reversed: false,
            ..folder.view.clone()
        });
        let options = view_options(&view, None, cx);
        if let Some(old) = &self.old {
            // Those that also have the new text stay until there is something new.
            old.dir.set_view(view_options(&old.view, Some(query), cx));
        }
        let services = Shared::of(cx).services.clone();
        let (wake, mut wakes) = mpsc::unbounded();
        let wakes_up = wake.clone();
        let dir = services.dirs.collect(
            folder.location().clone(),
            folder.snapshot.caps().unwrap_or_default(),
            options.clone(),
            move || _ = wakes_up.unbounded_send(Wake::Snapshot),
        );
        let tally = Arc::new(Tally::default());
        let walker = Walker {
            matcher,
            dir: dir.downgrade(),
            options: options.clone(),
            cancel: Cancel::new(),
            tally: tally.clone(),
            told: Mutex::default(),
        };
        let lines = self.lines_for(&view, cx);
        let mut results = Listing::found(dir, view, tally, wake, lines);
        results.task = Some(cx.spawn(async move |this, cx| {
            while let Some(wakes) = next_wakes(&mut wakes).await {
                let arrived = this.update(cx, |tab, cx| {
                    if wakes.contains(&Wake::Snapshot) {
                        tab.old_results_arrived();
                        tab.arrived(cx);
                        tab.names_settled();
                        tab.look_at_the_changed(cx);
                        cx.emit(TabEvent::Search);
                    }
                });
                if arrived.is_err() {
                    break;
                }
            }
        }));
        search.changed.take(); // it reads everything after those changes
        let (here, top) = (folder.snapshot.clone(), folder.location().clone());
        // A list from memory is still being compared with the folder.
        let read_again = read_again || folder.check.is_old();
        let here = Some(here).filter(|here| !read_again && is_complete(here));
        let (names, before) = search.names(read_again, &options.clone(), || {
            Walk::start(services.backends, top, here, options, walk::MEMORY)
        });
        search.word = Word {
            cancel: walker.cancel.clone(),
            waits_for: names.as_ref().map(Arc::downgrade).unwrap_or_default(),
        };
        let started = thread::Builder::new()
            .name("bex-search".into())
            .spawn(move || walker.run(names.as_ref(), before.as_deref()));
        if let Err(error) = started {
            results.dir.finish(Err(error.into()));
        }
        search.forget = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(KEPT_FOR).await;
                let over = this.update(cx, |tab, _| tab.forget_names());
                if over.unwrap_or(true) {
                    return;
                }
            }
        }));
        self.listing = Some(results);
        self.results = Some(search);
        self.follow_search(cx);
    }

    /// The rows from before the last letter have been filtered by it. Rows that don't have the new text go, unless none
    /// would be left: then all of them stand there for a moment longer, and [`follow_search`](Self::follow_search) ends
    /// that.
    fn old_results_arrived(&mut self) {
        let Some(old) = self.old.as_mut().filter(|old| old.tally.is_some()) else {
            return;
        };
        if !old.dir.snapshot().is_empty() {
            old.take_snapshot();
        }
    }

    /// Whether the rows from before the last letter are filtered by it, and may stay until there is something new.
    pub(crate) fn old_results_fit(&self) -> bool {
        self.results.is_some()
            && self.old.as_ref().is_some_and(|old| {
                let filter = &old.snapshot.view().filter;
                Some(filter.as_str()) == self.search.as_deref()
            })
    }

    /// Once the disk was compared with the names from before, those are not needed any more.
    fn names_settled(&mut self) {
        let finished = self.listing.as_ref().is_some_and(Listing::is_finished);
        if finished && let Some(search) = &mut self.results {
            let complete = search.walk.as_ref().is_some_and(|w| w.standing().complete);
            search.before.take_if(|_| complete);
        }
    }

    /// Nobody has typed for a while. Returns whether there is nothing left to let go of.
    fn forget_names(&mut self) -> bool {
        // As long as it is looking, it needs them.
        let finished = self.listing.as_ref().is_none_or(Listing::is_finished);
        if finished && let Some(search) = &mut self.results {
            search.forget_names();
        }
        finished
    }

    /// How the search goes, for the box.
    pub(crate) fn how_it_goes(&self) -> SearchState {
        let Some(listing) = &self.listing else {
            return SearchState::default();
        };
        let scopes = match self.place() {
            Location::S3 { .. } => Vec::new(),
            _ => vec![SearchScope::Subfolders, SearchScope::ThisFolder],
        };
        SearchState {
            scopes,
            scope: self.scope,
            found: self.search.as_ref().map(|_| listing.snapshot.len()),
            running: self.search.is_some() && !listing.is_finished(),
            note: None,
        }
    }
}

/// Whether a snapshot has everything that is in its folder, so that it need not be read again.
fn is_complete(folder: &Snapshot) -> bool {
    folder.view().filter.is_empty()
        && matches!(folder.state(), LoadState::Done | LoadState::Refreshing)
}

/// What one word needs on its threads.
struct Walker {
    matcher: Matcher,
    options: ViewOptions,
    dir: WeakDir,
    cancel: Cancel,
    tally: Arc<Tally>,
    /// The results that came from the names of before, by [`Location::folder_key`], as long as the disk has not said that
    /// they are still there.
    told: Mutex<HashMap<String, Told>>,
}

/// Results in one folder.
type Told = (Arc<Location>, HashMap<Name, Entry>);

/// Names that are not to be told again, by their folder.
type Known = HashMap<Arc<Location>, HashSet<Name>>;

/// The folders that nobody has read yet.
#[derive(Default)]
struct Queue {
    state: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    folders: VecDeque<Arc<Location>>,
    /// Folders that are being read. More can come out of them.
    busy: usize,
}

impl Walker {
    /// Looks through the names of a walk while they arrive. `before`: names that show at once, and that may be wrong by
    /// now.
    fn run(&self, names: Option<&Arc<Reading>>, before: Option<&Reading>) {
        let result = names.map_or(Ok(()), |names| self.search(names, before));
        if let Some(dir) = self.dir.upgrade()
            && !self.cancel.is_cancelled()
        {
            dir.finish(result);
        }
    }

    fn search(&self, names: &Arc<Reading>, before: Option<&Reading>) -> Result<()> {
        names.go_on();
        if let Some(before) = before {
            self.look_through(before, true);
        }
        self.look_through(names, false);
        self.cancel.check()?;
        self.tally.unread.fetch_add(names.result()?, Relaxed);
        if self.is_over() {
            names.rest(&self.cancel);
            return Ok(());
        }
        if let Some(rest) = names.left() {
            self.read_rest(rest);
        }
        self.cancel.check()?;
        if !self.is_over() {
            self.take_away_the_rest();
        }
        Ok(())
    }

    /// Tells what matches among the names, also among those that are still being read.
    fn look_through(&self, names: &Reading, may_be_wrong: bool) {
        /// The list shows something new 20 times a second. Looking at each folder by itself would wake this thread tens of
        /// thousands of times, but the first results are for now.
        const AT_ONCE: Duration = Duration::from_millis(100);
        const TOGETHER: Duration = Duration::from_millis(4);
        /// Once the screen is full and the first moment is over, more results only change how many there are. Drawing the
        /// window for that 20 times a second takes the processor from those who read.
        const ONLY_MORE: Duration = Duration::from_millis(200);
        const SCREENS: usize = 500;
        const FIRST_MOMENT: Duration = Duration::from_millis(500);
        let (mut at, mut plain) = (0, Vec::new());
        let since = Instant::now();
        while let Some(parts) = names.next(at, || self.is_over()) {
            for part in &parts {
                if self.is_over() {
                    return;
                }
                let found = part.matching(&self.matcher, &mut plain);
                if may_be_wrong && !found.is_empty() {
                    let mut told = self.told.lock();
                    let (_, here) = told
                        .entry(part.folder.folder_key())
                        .or_insert_with(|| (part.folder.clone(), HashMap::new()));
                    here.extend(
                        found
                            .iter()
                            .map(|entry| (entry.name.clone(), entry.clone())),
                    );
                    drop(told);
                    self.push(&part.folder, found);
                } else {
                    self.tell(&part.folder, found);
                }
            }
            at += parts.len();
            let lasts = since.elapsed();
            if lasts > FIRST_MOMENT && self.tally.found.load(Relaxed) >= SCREENS {
                names.gather(ONLY_MORE, || self.is_over());
            } else if lasts > AT_ONCE && parts.len() < 8 {
                thread::sleep(TOGETHER);
            }
        }
    }

    /// What there was no room for is read for this word alone.
    fn read_rest(&self, rest: Rest) {
        let queue = Queue::default();
        queue.state.lock().folders = rest.folders;
        let (backend, known) = (&*rest.backend, &rest.known);
        thread::scope(|scope| {
            for _ in 1..rest.readers {
                let reader = || self.read_all(backend, &queue, known);
                // Fewer of them find the same.
                if let Err(error) = thread::Builder::new()
                    .name("bex-search".into())
                    .spawn_scoped(scope, reader)
                {
                    log::debug!("one thread less for a search: {error}");
                }
            }
            self.read_all(backend, &queue, known);
        });
    }

    /// Results that the disk doesn't have any more.
    fn take_away_the_rest(&self) {
        let told = std::mem::take(&mut *self.told.lock());
        let Some(dir) = self.dir.upgrade() else {
            return;
        };
        for (folder, gone) in told.into_values() {
            let gone = gone.into_keys().map(|name| Change::Removed(name, None));
            let gone: Vec<_> = gone.collect();
            self.tally.found.fetch_sub(gone.len(), Relaxed);
            dir.apply_in(&folder, gone);
        }
    }

    fn is_over(&self) -> bool {
        self.cancel.is_cancelled() || self.tally.full.load(Relaxed)
    }

    /// Reads folders until none is left. What is near comes first.
    fn read_all(&self, backend: &dyn Backend, queue: &Queue, known: &Known) {
        let mut buffer = Vec::new();
        let mut state = queue.state.lock();
        loop {
            if self.is_over() {
                break;
            }
            let Some(folder) = state.folders.pop_front() else {
                if state.busy == 0 {
                    break;
                }
                queue.changed.wait(&mut state);
                continue;
            };
            state.busy += 1;
            drop(state);
            let known = known.get(&folder);
            let below = self.read(backend, &folder, known, &mut buffer);
            let below = below.unwrap_or_else(|error| {
                if !error.is_cancelled() {
                    log::debug!("not searched: {error}");
                    self.tally.unread.fetch_add(1, Relaxed);
                }
                Vec::new()
            });
            state = queue.state.lock();
            state.busy -= 1;
            state.folders.extend(below);
            queue.changed.notify_all();
        }
        queue.changed.notify_all();
    }

    /// Reads one folder and tells what matches in it, but for what is `known`. Returns the folders in it.
    fn read(
        &self,
        backend: &dyn Backend,
        folder: &Arc<Location>,
        known: Option<&HashSet<Name>>,
        buffer: &mut Vec<u64>,
    ) -> Result<Vec<Arc<Location>>> {
        let mut below = Vec::new();
        let listed = backend.list_with(folder, buffer, &self.cancel, &mut |mut entries| {
            entries.retain(|entry| {
                // What is in a hidden folder is hidden too, although it doesn't say so itself.
                !self.options.hides(entry.attrs)
                    && !known.is_some_and(|known| known.contains(&entry.name))
            });
            below.extend(folders_in(folder, &entries));
            self.look_at(folder, entries);
            if self.is_over() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        match listed {
            // What had arrived is good.
            Err(error) if !below.is_empty() && !error.is_cancelled() => {
                log::debug!("not all of it was searched: {error}");
                self.tally.unread.fetch_add(1, Relaxed);
                Ok(below)
            }
            other => other.map(|()| below),
        }
    }

    /// Tells which of these match, the best first.
    fn look_at(&self, folder: &Arc<Location>, entries: Vec<Entry>) {
        let (mut best, mut others) = (Vec::new(), Vec::new());
        let mut plain = Vec::new();
        for entry in entries {
            match self.matcher.fit(entry.name.as_ref(), &mut plain) {
                Some(Fit::Starts) => best.push(entry),
                Some(Fit::Contains) => others.push(entry),
                None => {}
            }
        }
        best.append(&mut others);
        self.tell(folder, best);
    }

    /// Shows what was found on the disk. What the names of before had shown already is only compared.
    fn tell(&self, folder: &Arc<Location>, mut found: Vec<Entry>) {
        if found.is_empty() {
            return;
        }
        let mut told = self.told.lock();
        if !told.is_empty()
            && let Some((_, here)) = told.get_mut(&folder.folder_key())
        {
            let mut changed = Vec::new();
            found.retain(|entry| {
                let Some(before) = here.remove(&entry.name) else {
                    return true;
                };
                let of = |entry: &Entry| (entry.kind, entry.size, entry.modified, entry.attrs);
                if of(&before) != of(entry) {
                    changed.push(Change::Modified(entry.clone()));
                }
                false
            });
            if let Some(dir) = self.dir.upgrade().filter(|_| !changed.is_empty()) {
                dir.apply_in(folder, changed);
            }
        }
        drop(told);
        self.push(folder, found);
    }

    fn push(&self, folder: &Arc<Location>, found: Vec<Entry>) {
        if found.is_empty() {
            return;
        }
        let all = self.tally.found.fetch_add(found.len(), Relaxed) + found.len();
        if all >= MOST {
            self.tally.full.store(true, Relaxed);
        }
        if let Some(dir) = self.dir.upgrade() {
            dir.push(folder.clone(), found);
        }
    }
}

/// What the list says when nothing was found.
pub(crate) fn nothing_found(listing: &Listing, query: &str) -> Message {
    let mut message = Message {
        text: format!("No items match “{}”.", query.trim()),
        ..Message::default()
    };
    match &listing.tally {
        Some(tally) => {
            let unread = match tally.unread.load(Relaxed) {
                0 => String::new(),
                1 => " One folder couldn't be opened.".into(),
                many => format!(" {many} folders couldn't be opened."),
            };
            message.more = Some(format!("Subfolders were searched too.{unread}"));
        }
        None => {
            message.more = Some("Only this folder was searched.".into());
            if !matches!(listing.location(), Location::S3 { .. }) {
                message.answers = vec![Answer::SearchSubfolders];
            }
        }
    }
    message
}

/// What the status bar adds to the number of results.
pub(crate) fn is_full(listing: &Listing) -> bool {
    let tally = listing.tally.as_ref();
    tally.is_some_and(|tally| tally.full.load(Relaxed))
}

/// Which folder a result is in, from the one that was searched on down: `names\natural-sort`.
pub(crate) fn folder_text(folder: &Location, top: &Location) -> SharedString {
    let mut text = top.title().trim_end_matches('\\').to_owned();
    for name in folder.names_below(top).unwrap_or_default() {
        text.push('\\');
        text.push_str(&name.display());
    }
    text.into()
}

/// Changes to items, by the folder they are in. Results come from many folders.
pub(crate) fn by_folder(
    changes: impl Iterator<Item = (Location, Change)>,
) -> Vec<(Location, Vec<Change>)> {
    let mut all: Vec<(Location, Vec<Change>)> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for (folder, change) in changes {
        let at = *known.entry(folder.folder_key()).or_insert(all.len());
        if at == all.len() {
            all.push((folder, Vec::new()));
        }
        all[at].1.push(change);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::{
        backend::{Backends, Caps},
        dir::DirEngine,
        location::Scheme,
        sort::NaturalKeyer,
        testing::{MemBackend, at},
    };

    /// Everything a word finds, with its folder, once it is over.
    fn look_for(word: &str, engine: &DirEngine, walk: &Walk, before: Option<&Walk>) -> Vec<String> {
        let options = ViewOptions::default();
        let dir = engine.collect(at(r"C:\w"), Caps::default(), options.clone(), || {});
        let walker = Walker {
            matcher: Matcher::new(word).unwrap(),
            options,
            dir: dir.downgrade(),
            cancel: Cancel::new(),
            tally: Arc::default(),
            told: Mutex::default(),
        };
        let before = before.and_then(Walk::reading).map(|before| &**before);
        walker.run(walk.reading(), before);
        let until = Instant::now() + Duration::from_secs(5);
        while !matches!(dir.snapshot().state(), LoadState::Done) {
            assert!(Instant::now() < until, "{:?}", dir.snapshot().state());
            thread::sleep(Duration::from_millis(2));
        }
        let shown = dir.snapshot();
        assert_eq!(walker.tally.found.load(Relaxed), shown.len());
        let rows = shown.rows(0..shown.len());
        let mut found: Vec<_> = rows
            .map(|item| {
                let at = shown.location_of(item.slot).unwrap();
                format!("{at} {}", item.size.unwrap_or(0))
            })
            .collect();
        found.sort();
        found
    }

    /// Whatever the limit is, every word finds the same, and nothing twice.
    #[test]
    fn the_limit_changes_nothing_that_is_found() {
        let disk = MemBackend::new();
        disk.set_batch(4);
        for folder in 0..30 {
            for file in 0..10 {
                let path = format!(r"C:\w\a{}\b{folder}\report {file}.txt", folder % 3);
                disk.add_file(&at(&path), vec![0; file]);
            }
            disk.add_dir(&at(&format!(r"C:\w\report {folder}")));
        }
        let backends = Backends::new();
        let shared: Arc<dyn Backend> = Arc::new(disk.clone());
        backends.register(Scheme::Local, move |_, _| Ok(shared.clone()));
        let engine = DirEngine::new(backends.clone(), Arc::new(NaturalKeyer));
        let start = |limit| {
            let options = ViewOptions::default();
            Walk::start(backends.clone(), at(r"C:\w"), None, options, limit)
        };
        let all = start(walk::MEMORY);
        assert_eq!(look_for("report", &engine, &all, None).len(), 330);
        for limit in [0, 700, 2000, 6000, 20_000] {
            let some = start(limit);
            for word in ["r", "report 1", "nothing"] {
                let right = look_for(word, &engine, &all, None);
                let found = look_for(word, &engine, &some, None);
                assert_eq!(found, right, "{word} with {limit}");
            }
        }

        // Compared with the disk, the names of before are put right.
        disk.delete(&at(r"C:\w\a0\b0\report 1.txt")).unwrap();
        disk.delete(&at(r"C:\w\report 11")).unwrap();
        disk.add_file(&at(r"C:\w\a1\b1\report 2.txt"), vec![0; 99]);
        disk.add_file(&at(r"C:\w\new\report 2.txt"), vec![0; 5]);
        for limit in [walk::MEMORY, 6000] {
            let now = start(limit);
            let right = look_for("report", &engine, &start(walk::MEMORY), None);
            assert_eq!(right.len(), 330 - 2 + 1);
            let found = look_for("report", &engine, &now, Some(&all));
            assert_eq!(found, right, "with {limit}");
        }
    }
}
