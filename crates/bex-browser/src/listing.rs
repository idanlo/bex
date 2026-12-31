//! One open folder in a tab: its rows, what is selected, and where the list is scrolled to.

use std::{
    cell::Cell,
    mem::{Discriminant, discriminant},
    ops::Range,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use bex_core::{
    Location, Name,
    dir::{
        Dir, DirEngine, GroupBy, Grouping, LoadState, RowCache, ScrollAnchor, Selection, Snapshot,
        Sort, ViewOptions, WeakDir,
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

use crate::{
    grid::Lines,
    groups::{Closed, Plan, Stop},
    icons::IconHandle,
    rows::Row,
    search::Tally,
    shared::Shared,
    tab::FilesTab,
};

/// Rows whose texts and icons are kept ready. A few screens.
const PREPARED: usize = 600;
/// The same for icons. A screen has room for far more of the small ones than for rows.
const PREPARED_CELLS: usize = 4000;
/// So many items at the top of the list may go to another group at once, and the list stays where it is.
const MOST_LEAVING: usize = 50;
/// More selected names than this are not remembered for Back.
const KEPT_NAMES: usize = 2000;
/// How long rows of a folder on another computer have to stay on the screen until their own icons are fetched. Longer than
/// a step takes for somebody who passes through folders, or a turn of the wheel for somebody who scrolls.
pub(crate) const IN_VIEW_FOR: Duration = Duration::from_millis(200);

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
    /// The groups that were closed. `None`: nobody has looked at it yet.
    pub closed: Option<Closed>,
}

impl Kept {
    /// Only an item to select: the folder one came out of, or a file whose path was typed.
    pub fn select(name: Name) -> Self {
        Self {
            selected: vec![name.clone()],
            focus: Some(name),
            top: None,
            closed: None,
        }
    }

    /// Whether there is something to bring back.
    pub fn is_something(&self) -> bool {
        self.focus.is_some() || self.top.is_some() || self.closed.is_some()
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
        Self::begin(location, options, dirs, Some(watcher))
    }

    /// Starts reading a folder that nobody has opened yet, and that may never be. It isn't watched, so whoever shows it
    /// calls [`Listing::check_later`].
    pub fn unwatched(location: &Location, options: ViewOptions, dirs: &DirEngine) -> Self {
        Self::begin(location, options, dirs, None)
    }

    fn begin(
        location: &Location,
        options: ViewOptions,
        dirs: &DirEngine,
        watcher: Option<&dyn Watcher>,
    ) -> Self {
        let (wake, wakes) = mpsc::unbounded();
        let watching = Arc::new(Watching {
            dir: OnceLock::new(),
            active: AtomicBool::new(true),
            wake: wake.clone(),
        });
        // Before the listing: what changes in between would be missed.
        let watch = watcher.and_then(|watcher| watch(location, &watching, watcher));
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

    /// Nobody wants it. Frees the memory on another thread, as [`Listing::discard`] does.
    pub fn discard(self, cx: &App) {
        self.dir.stop();
        cx.background_spawn(async move { drop(self) }).detach();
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
    ranges: Vec<Range<usize>>,
    missing: Vec<IconHandle>,
    /// Until the time is over. It can be over while the tab shows another folder, and this one may come back.
    waits: Rc<Cell<bool>>,
    _task: Task<()>,
}

/// How far a list from memory has been compared with its folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Check {
    /// It was read when it was opened, and nobody has to look again.
    #[default]
    Done,
    /// It is still being read for the first time, without anybody watching at the start. Then it is read once more.
    Later,
    /// It is what was here some time ago. The folder is being read behind it.
    Running,
    /// The same, but the person has stopped the reading. Nothing may be deleted on the word of such a list.
    Stopped,
}

impl Check {
    /// Its rows are from some time ago, whether or not somebody is looking what has become of them.
    pub fn is_old(self) -> bool {
        matches!(self, Self::Running | Self::Stopped)
    }
}

/// The item at the top of the list, for a list whose lines change: with other icons or in another window, a line has
/// others in it. Without this the list would creep up a little with every turn of the wheel.
#[derive(Clone, Copy)]
struct Top {
    row: usize,
    /// How far its line is scrolled out.
    inside: Pixels,
    /// Where the list was put for it. Somewhere else, the person has scrolled it.
    scrolled: Pixels,
}

/// Tells the lists of a tab apart, for what arrives from other threads.
static NUMBERS: AtomicU64 = AtomicU64::new(0);

pub(crate) struct Listing {
    pub number: u64,
    pub check: Check,
    /// Names that the person has given here while the list was being compared. They know them.
    pub given_names: Vec<Name>,
    /// Where the list from memory was put. Somewhere else, the person has scrolled it.
    put_at: Option<Pixels>,
    pub dir: Dir,
    pub snapshot: Arc<Snapshot>,
    pub selection: Rc<Selection>,
    pub rows: RowCache<Rc<Row>>,
    pub scroll: UniformListScrollHandle,
    /// How its items are laid out: one below the other, or in a grid.
    pub lines: Lines,
    /// Where that puts every row, and the headers of groups.
    pub plan: Plan,
    /// The groups that are closed.
    pub closed: Closed,
    /// The keyboard is on the header of this group, and not on the item that has the focus in the selection.
    pub header: Option<Arc<str>>,
    top: Cell<Option<Top>>,
    /// What the next frame scrolls to, in case it has other lines.
    aim: Cell<Option<(Stop, ScrollStrategy)>>,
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
        lines: Lines,
    ) -> (Self, UnboundedReceiver<Wake>) {
        let Opened {
            dir,
            first,
            watching,
            watch,
            wakes,
            ..
        } = opened;
        let closed = restore.as_ref().and_then(|kept| kept.closed.clone());
        let closed = closed.unwrap_or_default();
        let listing = Self {
            number: NUMBERS.fetch_add(1, Relaxed),
            check: Check::Done,
            given_names: Vec::new(),
            put_at: None,
            plan: Plan::new(&first, lines, &closed),
            closed,
            header: None,
            snapshot: first,
            dir,
            selection: Rc::default(),
            rows: prepared(&lines),
            scroll: UniformListScrollHandle::new(),
            lines,
            top: Cell::default(),
            aim: Cell::default(),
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
        lines: Lines,
    ) -> Self {
        let snapshot = dir.snapshot();
        Self {
            number: NUMBERS.fetch_add(1, Relaxed),
            check: Check::Done,
            given_names: Vec::new(),
            put_at: None,
            plan: Plan::new(&snapshot, lines, &Closed::default()),
            closed: Closed::default(),
            header: None,
            snapshot,
            dir,
            selection: Rc::default(),
            rows: prepared(&lines),
            scroll: UniformListScrollHandle::new(),
            lines,
            top: Cell::default(),
            aim: Cell::default(),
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
        if self.check == Check::Stopped {
            self.check = Check::Running;
        }
        self.dir.refresh();
    }

    /// Whether it can be kept for the way back once the tab has left it: all of it is here, and it has rows. An empty
    /// folder is read again as quickly as it would be shown, and "This folder is empty" must not be a guess.
    pub fn is_whole(&self) -> bool {
        self.tally.is_none()
            && !self.snapshot.is_empty()
            && self.snapshot.view().filter.is_empty()
            && (self.check == Check::Running
                || matches!(
                    self.snapshot.state(),
                    LoadState::Done | LoadState::Refreshing
                ))
    }

    /// Ends everything that goes on in it, for as long as the tab is somewhere else: no thread, no watcher, no handle.
    pub fn put_away(&mut self) {
        self.watching.active.store(false, Relaxed);
        self.stop_watching();
        self.dir.leave();
        // A filter, or hidden items, that the person asked for just before leaving and that never reached the screen.
        self.dir.set_view(self.snapshot.view().clone());
        // Icons and texts can be others by then, and are made again for one screen in no time.
        self.rows.clear();
    }

    /// Shows what was here when the tab left, and reads the folder again behind it.
    pub fn come_back(&mut self, restore: Option<Kept>, lines: Lines, cx: &App) {
        let now = self.dir.snapshot();
        if !now.is_empty() && !matches!(now.state(), LoadState::Failed(_)) {
            self.snapshot = now; // what was still on its way when the tab left
        }
        self.selection = Rc::default();
        self.scroll = UniformListScrollHandle::new();
        (self.top, self.aim) = Default::default();
        self.header = None;
        if let Some(closed) = restore.as_ref().and_then(|kept| kept.closed.clone()) {
            self.closed = closed;
        }
        self.arrange();
        self.lay_out(lines);
        self.fresh = true;
        self.restore = restore;
        self.stale = false;
        self.watching.active.store(true, Relaxed);
        self.check_now(cx);
        self.restore_kept(false);
        if self.fresh {
            Rc::make_mut(&mut self.selection).focus_row(&self.snapshot, 0);
        }
        self.put_at = Some(self.scroll_offset());
    }

    /// Watches it and reads it again, while its rows stay. From here on it is up to date once that has ended.
    pub fn check_now(&mut self, cx: &App) {
        self.watch_again(cx); // before reading, as when it is opened
        self.check = Check::Running;
        self.given_names.clear();
        self.put_at = None;
        self.tried_again = true;
        self.dir.refresh();
    }

    /// Takes a folder over that was read ahead and not watched.
    pub fn check_later(&mut self) {
        self.check = Check::Later;
    }

    /// Stops reading it: Esc. The rows stay, and are not taken for what is in the folder now.
    pub fn stop(&mut self) {
        self.dir.stop();
        if self.check != Check::Done {
            self.check = Check::Stopped;
        }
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
    pub fn take_snapshot(&mut self) -> bool {
        let now = self.dir.snapshot();
        if now.sequence() == self.snapshot.sequence() {
            return false;
        }
        let is_read = matches!(now.state(), LoadState::Loading | LoadState::Refreshing);
        if self.has_failed() && is_read {
            return false; // the message stays until there is something else to show
        }
        if matches!(now.state(), LoadState::Failed(_)) && !now.is_empty() {
            return self.lose_rows(&now);
        }
        let top = self.top_item();
        let before = std::mem::replace(&mut self.snapshot, now);
        let plan = self.plan.clone();
        self.arrange();
        if !matches!(
            self.snapshot.state(),
            LoadState::Loading | LoadState::Refreshing
        ) {
            self.tried_again = false;
        }
        // Not only in the last one: when the folder is read a second time right after the first, the last one has no news.
        let compares = self.check.is_old();
        let stopped = matches!(self.snapshot.state(), LoadState::Stopped);
        if compares && !stopped && self.dir.is_up_to_date(&self.snapshot) {
            self.check = Check::Done;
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
            if compares {
                self.let_go_of_renamed(&before);
            }
        }
        let offset = self.scroll_offset();
        // Below a pixel it is the drawing that has rounded it.
        let scrolled = self.put_at.is_some_and(|at| (at - offset).abs() >= px(1.));
        if order_of(&before) == order_of(&self.snapshot) {
            self.keep_place(&before, &plan, top);
        } else {
            self.show_new_order();
        }
        self.restore_kept(scrolled);
        self.put_at = self
            .put_at
            .filter(|_| !scrolled && self.check.is_old())
            .map(|_| self.scroll_offset());
        if self.fresh && !self.snapshot.is_empty() {
            // Rows still go in above it while it loads.
            Rc::make_mut(&mut self.selection).focus_row(&self.snapshot, 0);
        }
        changed
            || selected != self.selection.len()
            || focus != self.selection.focus()
            || sizes != self.selection.summary(&self.snapshot)
    }

    /// Takes rows out of the selection that turned out to have another name since the tab was here last. The person
    /// has chosen what they read in the old list, and Delete must not fall on a name that they haven't seen. Some
    /// servers also give the number of a deleted file to the next new one, which then looks like a new name.
    fn let_go_of_renamed(&mut self, before: &Snapshot) {
        let renamed: Vec<_> = self
            .selection
            .selected_rows(&self.snapshot)
            .filter(|item| {
                let was = before.item(item.slot);
                was.is_some_and(|was| was.name != item.name)
                    && !self
                        .given_names
                        .iter()
                        .any(|name| name.as_ref() == item.name)
            })
            .map(|item| item.slot)
            .collect();
        for slot in renamed {
            if let Some(row) = self.snapshot.row_of(slot) {
                let selection = Rc::make_mut(&mut self.selection);
                selection.set_rows(&self.snapshot, row..row + 1, false);
            }
        }
    }

    /// The folder has just gone away, with a share or a drive. A message stands where the rows were, so nothing may find
    /// them there any more: no click, no key, no command and no preview. What was selected is, once they are back.
    fn lose_rows(&mut self, now: &Snapshot) -> bool {
        let had_any = !self.selection.is_empty() || self.selection.focus().is_some();
        self.put_selection_away();
        self.snapshot = Arc::new(now.without_rows());
        self.arrange();
        self.tried_again = false;
        self.check = Check::Done;
        had_any
    }

    /// Selects nothing until the folder has been read again.
    pub fn put_selection_away(&mut self) {
        self.restore = Some(self.keep());
        self.selection = Rc::default();
        self.header = None;
        self.fresh = true;
    }

    /// Works out where everything is.
    pub fn arrange(&mut self) {
        self.plan = Plan::new(&self.snapshot, self.lines, &self.closed);
    }

    /// Takes over how the items are laid out now. The item at the top stays there, and so does the one with the focus if
    /// it is in sight.
    pub fn lay_out(&mut self, lines: Lines) {
        let was = self.lines;
        if was == lines {
            return;
        }
        let top = self.top_item();
        let offset = self.scroll_offset();
        let is_put = self.put_at.is_some_and(|at| (at - offset).abs() < px(1.));
        let focus = self.focused_stop();
        let height = {
            let state = self.scroll.0.borrow();
            state.last_item_size.map_or(px(0.), |size| size.item.height)
        };
        let in_sight = focus.filter(|stop| {
            let at = self.plan.extent(*stop);
            at.end + offset > px(0.) && at.start + offset < height
        });
        self.lines = lines;
        self.arrange();
        if was.picture() != lines.picture() {
            self.rows = prepared(&lines); // with icons of the other size
        }
        if lines.cells.is_some() {
            let handle = self.scroll.0.borrow().base_handle.clone();
            handle.set_offset(point(px(0.), handle.offset().y)); // Details can be scrolled sideways
        }
        if let Some((row, inside)) = top {
            let is_line = inside > px(0.) && matches!(self.plan.stop_of(row), Stop::Row(_));
            let grown = if is_line {
                lines.height / was.height
            } else {
                1.
            };
            self.scroll_to_inside(row, inside * grown);
        }
        if is_put {
            self.put_at = Some(self.scroll_offset());
        }
        let waits = self.scroll.0.borrow().deferred_scroll_to_item.is_some();
        match self.aim.get().filter(|_| waits) {
            Some((stop, strategy)) => self.scroll_to_stop(stop, strategy),
            None => {
                if let Some(stop) = in_sight {
                    self.scroll_to_stop(stop, ScrollStrategy::Nearest);
                }
            }
        }
    }

    /// Scrolls to an item with the next frame.
    pub fn scroll_to_row(&self, row: usize, strategy: ScrollStrategy) {
        self.scroll_to_stop(self.plan.stop_of(row), strategy);
    }

    /// The same for a header too.
    pub fn scroll_to_stop(&self, stop: Stop, strategy: ScrollStrategy) {
        self.aim.set(Some((stop, strategy)));
        // For a list with headers it only says that there is an aim.
        let line = match stop {
            Stop::Row(row) => self.lines.line_of(row),
            Stop::Header(_) => 0,
        };
        self.scroll.scroll_to_item(line, strategy);
    }

    /// What the next frame scrolls to, if it does.
    pub fn aim(&self) -> Option<(Stop, ScrollStrategy)> {
        self.aim.get()
    }

    /// The first item of the line at the top, or the one that it was scrolled to, and how far that line is scrolled out.
    /// `None` at the top of the list. For a header at the top it is the first item of the group, and a negative number.
    fn top_item(&self) -> Option<(usize, Pixels)> {
        let scrolled = -self.scroll_offset();
        if scrolled <= px(0.) {
            return None;
        }
        let known = |top: &Top| (top.scrolled - scrolled).abs() < px(1.);
        if let Some(top) = self.top.get().filter(known) {
            return Some((top.row, top.inside));
        }
        let row = if self.plan.is_grouped() {
            let last = (self.plan.height() - px(1.)).max(px(0.));
            let (section, line) = self.plan.at(scrolled.min(last))?;
            let from = self.plan.sections()[section].rows.start;
            from + line.unwrap_or(0) * self.lines.per_line
        } else {
            (scrolled / self.lines.height).floor() as usize * self.lines.per_line
        };
        Some((row, scrolled - self.plan.top_of(row)))
    }

    /// Scrolls to the line with an item, and so far beyond its top.
    fn scroll_to_inside(&self, row: usize, inside: Pixels) {
        let scrolled = (self.plan.top_of(row) + inside).max(px(0.));
        self.scroll_to(scrolled);
        self.top.set(Some(Top {
            row,
            inside,
            scrolled,
        }));
    }

    /// Keeps the same item in the first visible row, whatever came or went above it. At the top the list stays at the
    /// top: a new first item is news.
    fn keep_place(&mut self, before: &Snapshot, was: &Plan, top: Option<(usize, Pixels)>) {
        let Some((mut first, inside)) = top else {
            return;
        };
        if was.is_grouped() {
            let group = &was.sections()[was.section_of(first)];
            let now = self.plan.named(&group.name);
            if inside < px(0.) || group.closed {
                // A header is at the top. It stays there, whichever item is the first of its group now.
                if let Some(section) = now {
                    let row = self.plan.sections()[section].rows.start;
                    return self.scroll_to_inside(row, inside);
                }
            } else if let Some(section) = now {
                // An item that has gone to another group, because somebody has just saved it, doesn't take the list along.
                let rows = self.plan.sections()[section].rows.clone();
                let stays = |row: &usize| {
                    let slot = before.slot(*row);
                    let now = slot.and_then(|slot| self.snapshot.row_of(slot));
                    now.is_some_and(|now| rows.contains(&now))
                };
                let mut below = (first..group.rows.end).take(MOST_LEAVING);
                first = below.find(stays).unwrap_or(first);
            }
        }
        let row = ScrollAnchor::new(before, first, inside.into())
            .and_then(|mut anchor| anchor.row(before, &self.snapshot));
        if let Some(row) = row
            && (row != first || was.is_grouped())
        {
            self.scroll_to_inside(row, inside);
        }
    }

    /// Another order starts at its beginning: the largest, the newest. What is selected stays in sight.
    fn show_new_order(&mut self) {
        self.scroll_to(px(0.));
        let selection = &self.selection;
        let selected = selection.focus().filter(|&slot| selection.contains(slot));
        if let Some(row) = selected.and_then(|slot| self.snapshot.row_of(slot)) {
            self.scroll_to_row(row, ScrollStrategy::Nearest);
        }
    }

    /// Selects what was selected when the person left, as soon as the items are here. `scrolled`: the person has moved
    /// the list since, and it stays there.
    fn restore_kept(&mut self, scrolled: bool) {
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
        if focus.is_none() && kept.focus.is_some() && self.check == Check::Running {
            // It may be newer than this list. Meanwhile the list is where it was.
            let top = self.restore.as_mut().and_then(|kept| kept.top.take());
            if let Some((row, inside)) = self.find_top(top) {
                self.scroll_to_inside(row, inside);
            }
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
            if kept.closed.is_none() {
                self.open_group_of(row); // somebody has asked for this one
            }
            let selection = Rc::make_mut(&mut self.selection);
            if !(kept.selected.len() == 1 && selection.focused_row(&self.snapshot) == Some(row)) {
                selection.focus_row(&self.snapshot, row);
            }
            self.fresh = false;
        }
        if scrolled {
            return;
        }
        match self.find_top(kept.top) {
            Some((row, inside)) => self.scroll_to_inside(row, inside),
            None => {
                if let Some(row) = focus {
                    self.scroll_to_row(row, ScrollStrategy::Center);
                }
            }
        }
    }

    fn find_top(&self, top: Option<(Name, f32)>) -> Option<(usize, Pixels)> {
        let (name, inside) = top?;
        Some((self.snapshot.find(name.as_ref())?, px(inside)))
    }

    /// What to remember of it in the history.
    pub fn keep(&self) -> Kept {
        if let Some(kept) = &self.restore {
            return kept.clone(); // it never finished loading
        }
        let closed = (!self.closed.is_empty()).then(|| self.closed.clone());
        if self.fresh && self.scroll_offset() == px(0.) && closed.is_none() {
            return Kept::default();
        }
        let selected = if self.selection.len() <= KEPT_NAMES {
            let rows = self.selection.selected_rows(&self.snapshot);
            rows.map(|item| item.name.to_name()).collect()
        } else {
            Vec::new()
        };
        Kept {
            selected,
            focus: self
                .selection
                .focus()
                .and_then(|slot| Some(self.snapshot.item(slot)?.name.to_name())),
            top: self.top_item().and_then(|(first, inside)| {
                let item = self.snapshot.row(first)?;
                Some((item.name.to_name(), inside.into()))
            }),
            closed: Some(closed.unwrap_or_default()),
        }
    }

    fn scroll_offset(&self) -> Pixels {
        self.scroll.0.borrow().base_handle.offset().y
    }

    /// Moves the list, so that what has moved in it is where it was on the screen. The next frame puts it right at the end
    /// of the list.
    pub fn scroll_by(&self, by: Pixels) {
        if by != px(0.) {
            self.scroll_to((by - self.scroll_offset()).max(px(0.)));
        }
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
    /// `rows` are those at `ranges`.
    pub fn fetch_icons_later(
        &mut self,
        ranges: &[Range<usize>],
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
            && lingering.ranges == ranges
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
            ranges: ranges.to_vec(),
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

/// What decides the order, but for the day on which "Today" is.
fn order_of(snapshot: &Snapshot) -> (Sort, Option<(Discriminant<GroupBy>, bool)>) {
    let view = snapshot.view();
    let group = |group: Grouping| (discriminant(&group.by), group.descending);
    (view.sort, view.group.map(group))
}

fn prepared(lines: &Lines) -> RowCache<Rc<Row>> {
    RowCache::new(match lines.cells {
        Some(_) => PREPARED_CELLS,
        None => PREPARED,
    })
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
