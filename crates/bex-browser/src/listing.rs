//! One open folder in a tab: its rows, what is selected, and where the list is scrolled to.

use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use bex_core::{
    Location, Name,
    dir::{
        Dir, DirEngine, LoadState, RowCache, ScrollAnchor, Selection, Snapshot, ViewOptions,
        WeakDir,
    },
};
use bex_platform::{Registration, WatchEvent, Watcher};
use bex_settings::FolderView;
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedReceiver, UnboundedSender},
};
use gpui::{
    App, AppContext as _, Context, Pixels, ScrollStrategy, Task, UniformListScrollHandle, point, px,
};

use crate::{icons::IconHandle, rows::Row, search::Tally, shared::Shared, tab::FilesTab};

/// Rows whose texts and icons are kept ready. A few screens.
const PREPARED: usize = 600;
/// More selected names than this are not remembered for Back.
const KEPT_NAMES: usize = 2000;
/// How long rows of a folder on another computer have to stay on the screen until their own icons are fetched. Longer than
/// a step takes for somebody who passes through folders, or a turn of the wheel for somebody who scrolls.
const IN_VIEW_FOR: Duration = Duration::from_millis(200);

/// What happened on another thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wake {
    /// There is a new snapshot.
    Snapshot,
    /// The folder changed while the tab was in the background.
    Missed,
    /// The folder can't be watched any more.
    Unwatched,
}

/// What of a folder is remembered in the history: enough to come back to the same view.
#[derive(Clone, Debug, Default)]
pub(crate) struct Kept {
    pub selected: Vec<Name>,
    pub focus: Option<Name>,
    /// The item in the first row, and how far it is scrolled out.
    pub top: Option<(Name, f32)>,
}

impl Kept {
    /// Only an item to select: the folder one came out of, or a file whose path was typed.
    pub fn select(name: Name) -> Self {
        Self {
            selected: vec![name.clone()],
            focus: Some(name),
            top: None,
        }
    }
}

/// What the watcher's thread looks at.
struct Watching {
    dir: OnceLock<WeakDir>,
    /// The tab is in front. In the background, changes are only noted.
    active: AtomicBool,
    wake: UnboundedSender<Wake>,
}

/// A folder that is being read, with nothing of a window in it yet: it can be started on any thread.
pub(crate) struct Opened {
    pub dir: Dir,
    pub options: ViewOptions,
    /// As it was at the start: empty.
    first: Arc<Snapshot>,
    watching: Arc<Watching>,
    watch: Option<Registration>,
    pub wakes: UnboundedReceiver<Wake>,
}

impl Opened {
    /// Starts reading a folder, and watches it if that is possible.
    pub fn start(
        location: &Location,
        options: ViewOptions,
        dirs: &DirEngine,
        watcher: &dyn Watcher,
    ) -> Self {
        let (wake, wakes) = mpsc::unbounded();
        let watching = Arc::new(Watching {
            dir: OnceLock::new(),
            active: AtomicBool::new(true),
            wake: wake.clone(),
        });
        // Before the listing: what changes in between would be missed.
        let watch = watch(location, &watching, watcher);
        let dir = dirs.open(location.clone(), options.clone(), move || {
            wake.unbounded_send(Wake::Snapshot).ok();
        });
        watching.dir.set(dir.downgrade()).ok();
        Self {
            first: dir.snapshot(),
            dir,
            options,
            watching,
            watch,
            wakes,
        }
    }

    /// Tells it to whoever listens next.
    pub fn wake(&self, wake: Wake) {
        self.watching.wake.unbounded_send(wake).ok();
    }

    /// Whether there is something to show: rows, or that there are none.
    pub fn has_answer(&self) -> bool {
        let now = self.dir.snapshot();
        !now.is_empty() || !matches!(now.state(), LoadState::Loading)
    }
}

/// Rows that wait for their own icon, which is on another computer.
struct Lingering {
    /// The rows on the screen.
    range: Range<usize>,
    missing: Vec<IconHandle>,
    /// Until the time is over. It can be over while the tab shows another folder, and this one may come back.
    waits: Rc<Cell<bool>>,
    _task: Task<()>,
}

pub(crate) struct Listing {
    pub dir: Dir,
    pub snapshot: Arc<Snapshot>,
    pub selection: Rc<Selection>,
    pub rows: RowCache<Rc<Row>>,
    pub scroll: UniformListScrollHandle,
    /// How this folder is shown.
    pub view: FolderView,
    /// Nobody has touched the selection yet: the first item has the focus, and the first Down selects it.
    pub fresh: bool,
    /// What to bring back once the items are here.
    pub restore: Option<Kept>,
    /// Nobody tells about changes, so it is read again when the window comes to the front.
    pub unwatched: bool,
    /// It has to be read again when the tab comes to the front.
    pub stale: bool,
    /// Types whose name Windows was asked for.
    types_asked: usize,
    /// Which [round](bex_core::dir::TypeNames::round) of names these were.
    types_round: u64,
    /// Rows without their own icon that have just come into view.
    lingering: Option<Lingering>,
    watching: Arc<Watching>,
    watch: Option<Registration>,
    /// Watching was tried again, together with reading the folder.
    tried_again: bool,
    /// Its drive was not among the drives. It is read again when that one is back.
    pub drive_gone: bool,
    pub task: Option<Task<()>>,
    /// These are the results of a search, and not what is in one folder.
    pub tally: Option<Arc<Tally>>,
    /// S3 has no object below this address. It lists that as an empty folder.
    pub nothing_there: bool,
}

impl Listing {
    /// The list for a folder that is being read. What it reports arrives at the receiver.
    pub fn new(
        opened: Opened,
        view: FolderView,
        restore: Option<Kept>,
    ) -> (Self, UnboundedReceiver<Wake>) {
        let Opened {
            dir,
            first,
            watching,
            watch,
            wakes,
            ..
        } = opened;
        let listing = Self {
            snapshot: first,
            dir,
            selection: Rc::default(),
            rows: RowCache::new(PREPARED),
            scroll: UniformListScrollHandle::new(),
            view,
            fresh: true,
            restore,
            unwatched: watch.is_none(),
            stale: false,
            types_asked: 0,
            types_round: 0,
            lingering: None,
            watching,
            watch,
            tried_again: false,
            drive_gone: false,
            task: None,
            tally: None,
            nothing_there: false,
        };
        (listing, wakes)
    }

    /// The list for the results of a search, which somebody else finds. `wake` is what its directory wakes.
    pub fn found(
        dir: Dir,
        view: FolderView,
        tally: Arc<Tally>,
        wake: UnboundedSender<Wake>,
    ) -> Self {
        Self {
            snapshot: dir.snapshot(),
            dir,
            selection: Rc::default(),
            rows: RowCache::new(PREPARED),
            scroll: UniformListScrollHandle::new(),
            view,
            fresh: true,
            restore: None,
            unwatched: false,
            stale: false,
            types_asked: 0,
            types_round: 0,
            lingering: None,
            tried_again: false,
            drive_gone: false,
            watching: Arc::new(Watching {
                dir: OnceLock::new(),
                active: AtomicBool::new(true),
                wake,
            }),
            watch: None,
            task: None,
            tally: Some(tally),
            nothing_there: false,
        }
    }

    pub fn location(&self) -> &Location {
        self.dir.location()
    }

    /// A folder in an archive on a disk or share. Nobody watches the archive's file.
    pub fn is_in_archive(&self) -> bool {
        if self.tally.is_some() {
            return false; // results can't be read again, only searched for
        }
        let mut at = self.location();
        while let Location::Archive { file, .. } = at {
            at = file;
        }
        matches!(
            (self.location(), at),
            (Location::Archive { .. }, Location::Local(_))
        )
    }

    /// It could not be read, and says so where the rows would be.
    pub fn has_failed(&self) -> bool {
        matches!(self.snapshot.state(), LoadState::Failed(_))
    }

    /// Everything that will come has come.
    pub fn is_finished(&self) -> bool {
        !matches!(self.snapshot.state(), LoadState::Loading)
    }

    /// The tab came to the front, or went to the back.
    pub fn set_active(&mut self, active: bool, cx: &App) {
        let was_active = self.watching.active.swap(active, Relaxed);
        // The archive may be another file by now. Reading it again costs a look at its size and time if it isn't.
        self.stale |= active && !was_active && self.is_in_archive();
        if active && std::mem::take(&mut self.stale) {
            self.watch_again(cx);
            self.dir.refresh();
        }
    }

    fn watch_again(&mut self, cx: &App) {
        let watcher = Shared::of(cx).services.platform.watcher.clone();
        self.watch = watch(self.location(), &self.watching, &*watcher);
        self.unwatched = self.watch.is_none();
    }

    /// Reads it again. What could not be watched is tried once more: a drive or a share can be back.
    pub fn refresh(&mut self, cx: &App) {
        if self.watch.is_none() {
            self.watch_again(cx);
            self.tried_again = true;
        }
        self.dir.refresh();
    }

    /// It can't be watched any more, or still not. Unless it is being read already, that tells whether it is there.
    pub fn is_unwatched(&mut self) {
        self.watch = None;
        self.unwatched = true;
        if !std::mem::take(&mut self.tried_again) {
            self.dir.refresh();
        }
    }

    /// The folder changed while nobody looked, or can't be watched any more.
    pub fn stop_watching(&mut self) {
        self.watch = None;
    }

    /// Takes over what the model has published. Returns whether the selection or the focus is another one now, or the
    /// item with the focus or the size of the selected ones has changed: what shows it has to look again.
    pub fn take_snapshot(&mut self, row_height: Pixels) -> bool {
        let now = self.dir.snapshot();
        if now.sequence() == self.snapshot.sequence() {
            return false;
        }
        let is_read = matches!(now.state(), LoadState::Loading | LoadState::Refreshing);
        if self.has_failed() && is_read {
            return false; // the message stays until there is something else to show
        }
        if matches!(now.state(), LoadState::Failed(_)) && !now.is_empty() {
            return self.lose_rows(&now, row_height);
        }
        let before = std::mem::replace(&mut self.snapshot, now);
        if !matches!(
            self.snapshot.state(),
            LoadState::Loading | LoadState::Refreshing
        ) {
            self.tried_again = false;
        }
        let (selected, focus) = (self.selection.len(), self.selection.focus());
        let sizes = self.selection.summary(&before);
        let seen = |snapshot: &Snapshot| {
            let item = snapshot.item(focus?)?;
            Some((item.name.to_name(), item.size, item.modified))
        };
        let changed = seen(&before) != seen(&self.snapshot);
        if !self.selection.is_empty() || self.selection.focus().is_some() {
            Rc::make_mut(&mut self.selection).follow(&before, &self.snapshot);
        }
        if before.view().sort == self.snapshot.view().sort {
            self.keep_place(&before, row_height);
        } else {
            self.show_new_order();
        }
        self.restore_kept(row_height);
        if self.fresh && !self.snapshot.is_empty() {
            // Rows still go in above it while it loads.
            Rc::make_mut(&mut self.selection).focus_row(&self.snapshot, 0);
        }
        changed
            || selected != self.selection.len()
            || focus != self.selection.focus()
            || sizes != self.selection.summary(&self.snapshot)
    }

    /// The folder has just gone away, with a share or a drive. A message stands where the rows were, so nothing may find
    /// them there any more: no click, no key, no command and no preview. What was selected is, once they are back.
    fn lose_rows(&mut self, now: &Snapshot, row_height: Pixels) -> bool {
        let had_any = !self.selection.is_empty() || self.selection.focus().is_some();
        self.put_selection_away(row_height);
        self.snapshot = Arc::new(now.without_rows());
        self.tried_again = false;
        had_any
    }

    /// Selects nothing until the folder has been read again.
    pub fn put_selection_away(&mut self, row_height: Pixels) {
        self.restore = Some(self.keep(row_height));
        self.selection = Rc::default();
        self.fresh = true;
    }

    /// Keeps the same item in the first visible row, whatever came or went above it. At the top the list stays at the
    /// top: a new first item is news.
    fn keep_place(&mut self, before: &Snapshot, row_height: Pixels) {
        let scrolled = -self.scroll_offset();
        if scrolled <= px(0.) || row_height <= px(0.) {
            return;
        }
        let first = (scrolled / row_height).floor() as usize;
        let inside = scrolled - row_height * first as f32;
        let row = ScrollAnchor::new(before, first, inside.into())
            .and_then(|mut anchor| anchor.row(before, &self.snapshot));
        if let Some(row) = row
            && row != first
        {
            self.scroll_to(row_height * row as f32 + inside);
        }
    }

    /// Another order starts at its beginning: the largest, the newest. What is selected stays in sight.
    fn show_new_order(&mut self) {
        self.scroll_to(px(0.));
        let selection = &self.selection;
        let selected = selection.focus().filter(|&slot| selection.contains(slot));
        if let Some(row) = selected.and_then(|slot| self.snapshot.row_of(slot)) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// Selects what was selected when the person left, as soon as the items are here.
    fn restore_kept(&mut self, row_height: Pixels) {
        let Some(kept) = &self.restore else {
            return;
        };
        // While rows still arrive, wait for the one that has the focus. It is what the person looks for.
        let focus = kept.focus.as_ref().and_then(|name| {
            let row = self.snapshot.find(name.as_ref())?;
            // The nearest one by another spelling of the name doesn't count while there may be an exact one.
            Some(row)
        });
        if focus.is_none() && !self.is_finished() {
            return;
        }
        let Some(kept) = self.restore.take() else {
            return;
        };
        let selection = Rc::make_mut(&mut self.selection);
        selection.clear();
        if kept.selected.len() == 1 {
            if let Some(row) = self.snapshot.find(kept.selected[0].as_ref()) {
                selection.select(&self.snapshot, row);
            }
        } else if !kept.selected.is_empty() {
            let wanted: std::collections::HashSet<_> =
                kept.selected.iter().map(Name::as_bytes).collect();
            for row in 0..self.snapshot.len() {
                let item = self.snapshot.row(row);
                if item.is_some_and(|item| wanted.contains(item.name.as_bytes())) {
                    selection.set_rows(&self.snapshot, row..row + 1, true);
                }
            }
        }
        if let Some(row) = focus {
            if !(kept.selected.len() == 1 && selection.focused_row(&self.snapshot) == Some(row)) {
                selection.focus_row(&self.snapshot, row);
            }
            self.fresh = false;
        }
        match kept.top.and_then(|(name, inside)| {
            let row = self.snapshot.find(name.as_ref())?;
            Some(row_height * row as f32 + px(inside))
        }) {
            Some(offset) => self.scroll_to(offset),
            None => {
                if let Some(row) = focus {
                    self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                }
            }
        }
    }

    /// What to remember of it in the history.
    pub fn keep(&self, row_height: Pixels) -> Kept {
        if let Some(kept) = &self.restore {
            return kept.clone(); // it never finished loading
        }
        if self.fresh && self.scroll_offset() == px(0.) {
            return Kept::default();
        }
        let selected = if self.selection.len() <= KEPT_NAMES {
            let rows = self.selection.selected_rows(&self.snapshot);
            rows.map(|item| item.name.to_name()).collect()
        } else {
            Vec::new()
        };
        let scrolled = -self.scroll_offset();
        let first = (scrolled / row_height.max(px(1.))).floor().max(0.) as usize;
        Kept {
            selected,
            focus: self
                .selection
                .focus()
                .and_then(|slot| Some(self.snapshot.item(slot)?.name.to_name())),
            top: self
                .snapshot
                .row(first)
                .filter(|_| scrolled > px(0.))
                .map(|item| {
                    let inside = scrolled - row_height * first as f32;
                    (item.name.to_name(), inside.into())
                }),
        }
    }

    fn scroll_offset(&self) -> Pixels {
        self.scroll.0.borrow().base_handle.offset().y
    }

    fn scroll_to(&self, offset: Pixels) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        handle.set_offset(point(handle.offset().x, -offset));
    }

    /// Gives the types that have appeared since the last time the names Windows has for them. It is asked for those that
    /// nobody has seen since Bex started.
    pub fn name_types(&mut self, cx: &App) {
        let types = self.snapshot.types();
        let round = Shared::of(cx).services.dirs.type_names().round();
        if std::mem::replace(&mut self.types_round, round) != round {
            self.types_asked = 0; // file associations have changed since
        }
        if self.types_asked == types.len() {
            return;
        }
        let services = &Shared::of(cx).services;
        let dirs = services.dirs.clone();
        let (mut known, mut new) = (Vec::new(), Vec::new());
        for file_type in types.iter().skip(self.types_asked) {
            // Bex says "Folder", and so does Windows.
            if file_type.kind.is_container() {
                continue;
            }
            let extension = file_type.extension.clone();
            match dirs.type_names().get(&extension) {
                Some(name) if name == file_type.name => {}
                // Another folder has asked since this type was seen here.
                Some(name) => known.push((extension, name)),
                None => new.push(extension),
            }
        }
        self.types_asked = types.len();
        if !known.is_empty() {
            self.dir.set_type_names(known);
        }
        if new.is_empty() {
            return;
        }
        let dir = self.dir.downgrade();
        services.platform.shell.type_names(
            new,
            Box::new(move |names| match names {
                Ok(names) => {
                    // After a change of the file associations everybody asks again.
                    if dirs.type_names().learn(round, &names)
                        && let Some(dir) = dir.upgrade()
                    {
                        dir.set_type_names(names);
                    }
                }
                Err(error) => log::debug!("no type names: {error}"),
            }),
        );
    }

    /// Fetches the icons that files on other computers have of their own for the rows on the screen, once these have
    /// stayed there for a moment: every one of them is several questions to the server. Called whenever the rows are drawn.
    /// `rows` are those at `range`.
    pub fn fetch_icons_later(
        &mut self,
        range: Range<usize>,
        rows: &[Rc<Row>],
        cx: &mut Context<FilesTab>,
    ) {
        let missing = rows.iter().filter(|row| row.icon.is_later());
        let missing: Vec<IconHandle> = missing.map(|row| row.icon.clone()).collect();
        if missing.is_empty() {
            self.lingering = None;
            return;
        }
        if let Some(lingering) = &mut self.lingering
            && lingering.range == range
            && lingering.waits.get()
        {
            lingering.missing = missing;
            return;
        }
        let wait = cx.background_executor().timer(IN_VIEW_FOR);
        let waits = Rc::new(Cell::new(true));
        let waited = waits.clone();
        let task = cx.spawn(async move |tab, cx| {
            wait.await;
            waited.set(false);
            tab.update(cx, |tab, cx| {
                let these = |lingering: &mut Lingering| Rc::ptr_eq(&lingering.waits, &waited);
                let lingering = tab.shown_mut().and_then(|now| now.lingering.take_if(these));
                if let Some(Lingering { missing, .. }) = lingering {
                    let (tab, icons) = (cx.entity_id(), Shared::of(cx).icons.clone());
                    icons.update(cx, |icons, _| icons.fetch(tab, missing));
                }
            })
            .ok();
        });
        self.lingering = Some(Lingering {
            range,
            missing,
            waits,
            _task: task,
        });
    }

    /// Frees the memory on another thread: letting go of half a million names takes a while.
    pub fn discard(self, cx: &App) {
        self.dir.stop();
        let (dir, snapshot) = (self.dir, self.snapshot);
        cx.background_spawn(async move { drop((dir, snapshot)) })
            .detach();
    }
}

fn watch(
    location: &Location,
    watching: &Arc<Watching>,
    watcher: &dyn Watcher,
) -> Option<Registration> {
    // Only what is on a disk. The files inside an archive don't change behind our back.
    let Location::Local(path) = location else {
        return None;
    };
    if path.is_server() {
        return None;
    }
    let watching = watching.clone();
    let on_event = move |event| match event {
        WatchEvent::Changed(notices) => {
            if watching.active.load(Relaxed) {
                if let Some(dir) = watching.dir.get().and_then(WeakDir::upgrade) {
                    dir.notice(notices);
                }
            } else {
                // Said more than once until the main thread ends it, which does no harm.
                watching.wake.unbounded_send(Wake::Missed).ok();
            }
        }
        WatchEvent::Gone => _ = watching.wake.unbounded_send(Wake::Unwatched),
    };
    watcher
        .watch(path, Box::new(on_event))
        .inspect_err(|error| log::debug!("{} is not watched: {error}", path.display()))
        .ok()
}

/// All that are waiting, without doubles.
pub(crate) async fn next_wakes(wakes: &mut UnboundedReceiver<Wake>) -> Option<Vec<Wake>> {
    let mut all = vec![wakes.next().await?];
    while let Ok(wake) = wakes.try_recv() {
        if !all.contains(&wake) {
            all.push(wake);
        }
    }
    Some(all)
}
