//! One open folder in a tab: its rows, what is selected, and where the list is scrolled to.

use std::{
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use bex_core::{
    Location, Name,
    dir::{Dir, LoadState, RowCache, ScrollAnchor, Selection, Snapshot, ViewOptions, WeakDir},
};
use bex_platform::{Registration, WatchEvent};
use bex_settings::FolderView;
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedReceiver, UnboundedSender},
};
use gpui::{
    App, AppContext as _, Pixels, ScrollStrategy, Task, UniformListScrollHandle, point, px,
};

use crate::{rows::Row, search::Tally, shared::Shared};

/// Rows whose texts and icons are kept ready. A few screens.
const PREPARED: usize = 600;
/// More selected names than this are not remembered for Back.
const KEPT_NAMES: usize = 2000;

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
    watching: Arc<Watching>,
    watch: Option<Registration>,
    pub task: Option<Task<()>>,
    /// These are the results of a search, and not what is in one folder.
    pub tally: Option<Arc<Tally>>,
}

impl Listing {
    /// Starts reading a folder. What it reports arrives at the receiver.
    pub fn open(
        location: &Location,
        view: FolderView,
        options: ViewOptions,
        restore: Option<Kept>,
        cx: &App,
    ) -> (Self, UnboundedReceiver<Wake>) {
        let services = &Shared::of(cx).services;
        let (wake, wakes) = mpsc::unbounded();
        let watching = Arc::new(Watching {
            dir: OnceLock::new(),
            active: AtomicBool::new(true),
            wake: wake.clone(),
        });
        // Before the listing: what changes in between would be missed.
        let watch = watch(location, &watching, cx);
        let dir = services.dirs.open(location.clone(), options, move || {
            wake.unbounded_send(Wake::Snapshot).ok();
        });
        watching.dir.set(dir.downgrade()).ok();
        let listing = Self {
            snapshot: dir.snapshot(),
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
            watching,
            watch,
            task: None,
            tally: None,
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
            watching: Arc::new(Watching {
                dir: OnceLock::new(),
                active: AtomicBool::new(true),
                wake,
            }),
            watch: None,
            task: None,
            tally: Some(tally),
        }
    }

    pub fn location(&self) -> &Location {
        self.dir.location()
    }

    /// Everything that will come has come.
    pub fn is_finished(&self) -> bool {
        !matches!(self.snapshot.state(), LoadState::Loading)
    }

    /// The tab came to the front, or went to the back.
    pub fn set_active(&mut self, active: bool, cx: &App) {
        self.watching.active.store(active, Relaxed);
        if active && std::mem::take(&mut self.stale) {
            self.watch = watch(self.location(), &self.watching, cx);
            self.unwatched = self.watch.is_none();
            self.dir.refresh();
        }
    }

    /// The folder changed while nobody looked, or can't be watched any more.
    pub fn stop_watching(&mut self) {
        self.watch = None;
    }

    /// Takes over what the model has published. Returns whether the selection or the focus is another one now, or the
    /// item with the focus has changed: what shows it has to look again.
    pub fn take_snapshot(&mut self, row_height: Pixels) -> bool {
        let now = self.dir.snapshot();
        if now.sequence() == self.snapshot.sequence() {
            return false;
        }
        let before = std::mem::replace(&mut self.snapshot, now);
        let (selected, focus) = (self.selection.len(), self.selection.focus());
        let seen = |snapshot: &Snapshot| {
            let item = snapshot.item(focus?)?;
            Some((item.name.to_name(), item.size, item.modified))
        };
        let changed = seen(&before) != seen(&self.snapshot);
        if !self.selection.is_empty() || self.selection.focus().is_some() {
            Rc::make_mut(&mut self.selection).follow(&before, &self.snapshot);
        }
        self.keep_place(&before, row_height);
        self.restore_kept(row_height);
        if self.fresh && !self.snapshot.is_empty() {
            // Rows still go in above it while it loads.
            Rc::make_mut(&mut self.selection).focus_row(&self.snapshot, 0);
        }
        changed || selected != self.selection.len() || focus != self.selection.focus()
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

    /// Asks Windows what it calls the types that have appeared since the last time.
    pub fn name_types(&mut self, cx: &App) {
        let types = self.snapshot.types();
        let new: Vec<Arc<str>> = types
            .iter()
            .skip(self.types_asked)
            // Bex says "Folder", and so does Windows.
            .filter(|file_type| !file_type.kind.is_container())
            .map(|file_type| file_type.extension.clone())
            .collect();
        self.types_asked = types.len();
        if new.is_empty() {
            return;
        }
        let dir = self.dir.downgrade();
        Shared::of(cx).services.platform.shell.type_names(
            new,
            Box::new(move |names| match names {
                Ok(names) => {
                    if let Some(dir) = dir.upgrade() {
                        dir.set_type_names(names);
                    }
                }
                Err(error) => log::debug!("no type names: {error}"),
            }),
        );
    }

    /// Frees the memory on another thread: letting go of half a million names takes a while.
    pub fn discard(self, cx: &App) {
        self.dir.stop();
        let (dir, snapshot) = (self.dir, self.snapshot);
        cx.background_spawn(async move { drop((dir, snapshot)) })
            .detach();
    }
}

fn watch(location: &Location, watching: &Arc<Watching>, cx: &App) -> Option<Registration> {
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
    let watcher = &Shared::of(cx).services.platform.watcher;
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
