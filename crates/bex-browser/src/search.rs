//! Searching below the open folder (ux-spec.md, section 6). The results are a list of their own, from many folders, and
//! the folder waits behind it as the person left it.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

use bex_core::{
    Entry, Location,
    backend::{Backend, Backends},
    dir::{Change, Fit, LoadState, Matcher, Snapshot, Sort, SortBy, ViewOptions, WeakDir},
    error::Result,
    job::Cancel,
};
use bex_settings::FolderView;
use bex_workbench::{SearchScope, SearchState, TabEvent};
use futures::channel::mpsc;
use gpui::{App, AppContext as _, Context, SharedString, Window};
use parking_lot::{Condvar, Mutex};

use crate::{
    listing::{Check, Listing, Wake, next_wakes},
    messages::{Answer, Message},
    shared::Shared,
    tab::{FilesTab, view_options},
};

/// Folders below are not looked into before the person has stopped typing for this long. What is in the open folder
/// itself shows at once.
const TYPING: Duration = Duration::from_millis(150);
/// Folders that are read at the same time. Most of the time goes into waiting for the disk, or for a server.
const READERS: usize = 6;
/// Nobody looks through more. The first letter of a word is in half of the names of a disk.
const MOST: usize = 100_000;

/// A search that shows its results instead of the folder.
pub(crate) struct Search {
    /// The folder, as the person left it.
    pub folder: Listing,
    /// It is still drawn, because nothing has been found so far and the search has only just begun.
    pub folder_shows: bool,
    walk: Walk,
}

/// Ends the threads of a search with it.
struct Walk(Cancel);

impl Drop for Walk {
    fn drop(&mut self) {
        self.0.cancel();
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

    /// The open folder, and results if there are any: everything that wants to hear what became of a file.
    pub(crate) fn listings(&self) -> impl Iterator<Item = &Listing> {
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

    /// An undo has changed something in these folders. What it has put back is a result again, if it was one: nobody
    /// watches all the folders that results are in.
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
        let (dir, cancel) = (listing.dir.downgrade(), search.walk.0.clone());
        let backends = Shared::of(cx).services.backends.clone();
        cx.background_spawn(async move {
            let (mut found, mut plain) = (Vec::new(), Vec::new());
            for folder in folders {
                let mut here = Vec::new();
                let listed = backends.for_location(&folder).and_then(|backend| {
                    backend.list(&folder, &cancel, &mut |mut entries| {
                        entries.retain(|entry| {
                            let fits = matcher.fit(entry.name.as_ref(), &mut plain).is_some();
                            fits && !options.hides(entry.attrs)
                        });
                        here.append(&mut entries);
                        ControlFlow::Continue(())
                    })
                });
                if let Err(error) = listed {
                    log::debug!("not looked through again: {error}");
                }
                found.push((folder, here));
            }
            let Some(dir) = dir.upgrade().filter(|_| !cancel.is_cancelled()) else {
                return;
            };
            let shown = dir.snapshot();
            let slots = shown.slots().iter();
            let there: HashSet<String> = slots
                .filter_map(|&slot| Some(shown.location_of(slot)?.to_key()))
                .collect();
            for (folder, mut here) in found {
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
                Search {
                    folder: before,
                    folder_shows: true,
                    walk: Walk(Cancel::new()),
                }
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
        search.walk = Walk(Cancel::new());
        let folder = &search.folder;
        if !folder.snapshot.view().filter.is_empty() {
            folder.dir.set_view(view_options(&folder.view, None, cx));
        }
        // The best first, until a header is clicked.
        let view = view.unwrap_or_else(|| FolderView {
            sort: Sort::new(SortBy::Arrival),
            ..folder.view.clone()
        });
        let options = view_options(&view, None, cx);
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
            options,
            dir: dir.downgrade(),
            cancel: search.walk.0.clone(),
            tally: tally.clone(),
        };
        let mut results = Listing::found(dir, view, tally, wake);
        results.task = Some(cx.spawn(async move |this, cx| {
            while let Some(wakes) = next_wakes(&mut wakes).await {
                let arrived = this.update(cx, |tab, cx| {
                    if wakes.contains(&Wake::Snapshot) {
                        tab.arrived(cx);
                        cx.emit(TabEvent::Search);
                    }
                });
                if arrived.is_err() {
                    break;
                }
            }
        }));
        let (here, top) = (folder.snapshot.clone(), folder.location().clone());
        // A list from memory is still being compared with the folder.
        let read_again = read_again || folder.check == Check::Running;
        let here = Some(here).filter(|here| !read_again && is_complete(here));
        let started = thread::Builder::new()
            .name("bex-search".into())
            .spawn(move || walker.run(&services.backends, top, here));
        if let Err(error) = started {
            results.dir.finish(Err(error.into()));
        }
        self.listing = Some(results);
        self.results = Some(search);
        self.follow_search(cx);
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

/// What one search needs on its threads.
struct Walker {
    matcher: Matcher,
    options: ViewOptions,
    dir: WeakDir,
    cancel: Cancel,
    tally: Arc<Tally>,
}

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
    /// Looks through a folder and everything below it. `here`: what is in the folder itself, if that is known.
    fn run(&self, backends: &Backends, top: Location, here: Option<Arc<Snapshot>>) {
        let result = self.search(backends, top, here);
        if let Some(dir) = self.dir.upgrade()
            && !self.cancel.is_cancelled()
        {
            dir.finish(result);
        }
    }

    fn search(
        &self,
        backends: &Backends,
        top: Location,
        here: Option<Arc<Snapshot>>,
    ) -> Result<()> {
        let top = Arc::new(top);
        let mut below = VecDeque::new();
        // Asked for before the first folder below: for an archive it opens the file.
        let backend = match here {
            Some(here) => {
                let entries = here.rows(0..here.len()).map(|item| item.to_entry());
                below.extend(self.look_at(&top, entries));
                thread::sleep(TYPING);
                self.cancel.check()?;
                backends.for_location(&top)?
            }
            None => {
                let backend = backends.for_location(&top)?;
                below.extend(self.read(&*backend, &top)?);
                thread::sleep(TYPING);
                backend
            }
        };
        let queue = Queue::default();
        queue.state.lock().folders = below;
        thread::scope(|scope| {
            for _ in 1..READERS {
                let reader = || self.read_all(&*backend, &queue);
                // Fewer of them find the same.
                if let Err(error) = thread::Builder::new()
                    .name("bex-search".into())
                    .spawn_scoped(scope, reader)
                {
                    log::debug!("one thread less for a search: {error}");
                }
            }
            self.read_all(&*backend, &queue);
        });
        self.cancel.check()
    }

    fn is_over(&self) -> bool {
        self.cancel.is_cancelled() || self.tally.full.load(Relaxed)
    }

    /// Reads folders until none is left. What is near comes first.
    fn read_all(&self, backend: &dyn Backend, queue: &Queue) {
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
            let below = self.read(backend, &folder).unwrap_or_else(|error| {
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

    /// Reads one folder and tells what matches in it. Returns the folders in it.
    fn read(&self, backend: &dyn Backend, folder: &Arc<Location>) -> Result<Vec<Arc<Location>>> {
        let mut below = Vec::new();
        let listed = backend.list(folder, &self.cancel, &mut |entries| {
            below.extend(self.look_at(folder, entries));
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

    /// Tells which of these match, the best first. Returns the folders among them that are to be looked into.
    fn look_at(
        &self,
        folder: &Arc<Location>,
        entries: impl IntoIterator<Item = Entry>,
    ) -> Vec<Arc<Location>> {
        let (mut best, mut others, mut below) = (Vec::new(), Vec::new(), Vec::new());
        let mut plain = Vec::new();
        for entry in entries {
            // What is in a hidden folder is hidden too, although it doesn't say so itself.
            if self.options.hides(entry.attrs) {
                continue;
            }
            // Links are not followed: they can lead in circles, and what they lead to is found where it is.
            if entry.kind.is_container() && !entry.attrs.is_link() {
                below.extend(folder.child(&entry.name, entry.kind).map(Arc::new));
            }
            match self.matcher.fit(entry.name.as_ref(), &mut plain) {
                Some(Fit::Starts) => best.push(entry),
                Some(Fit::Contains) => others.push(entry),
                None => {}
            }
        }
        best.append(&mut others);
        if best.is_empty() {
            return below;
        }
        let found = self.tally.found.fetch_add(best.len(), Relaxed) + best.len();
        if found >= MOST {
            self.tally.full.store(true, Relaxed);
        }
        if let Some(dir) = self.dir.upgrade() {
            dir.push(folder.clone(), best);
        }
        below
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
