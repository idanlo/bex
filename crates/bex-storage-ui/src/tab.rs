//! One Storage tab: where it is, the scan that runs for it, and what its commands do.

use std::{rc::Rc, sync::Arc, time::Duration};

use bex_core::{Error, ErrorKind, Kind, Location, Scheme, Time, backend::Backends};
use bex_platform::{Format, Places, VolumeInfo};
use bex_scan::{NodeId, Phase, Saved, Scan, Show, SizeBy, Status};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, IconName, IconSource, Sentence, TypeExt as _,
    metrics,
};
use bex_workbench::{
    Address, AppSettings, BarItem, BarMenu, Command, CommandBarLayout, CommandScope, Crumb, Dialog,
    DialogAnswer, History, HistoryEntry, MenuEntry, MenuItem, MenuItemKind, MenuOptions,
    NavigateTo, Navigation, OpenIn, Placement, SelectedItem, StatusText, TabEvent, TabItem,
    TabRequest, TabSelection, Workbench, show_dialog, show_menu,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    Action, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render, Role,
    SharedString, StyleRefinement, Styled as _, Task, WeakEntity, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};
use serde_json::{Value, json};

use crate::{
    KIND, OpenFolder, OpenLocation, Rescan, RescanFolder, Shared, StopScan,
    board::{Board, ListOf, Order, unreadable_below},
    can_show,
    drives::Drives,
    header::{Header, HeaderEvent, Words},
    map::{MapEvent, MapView, Zoom},
    picture::{Picture, Target},
    saved_root,
    side::{self, SideEvent, SideList},
    start::{Chosen, Start},
    text, unreadable,
};

/// The list is hidden when the page is narrower: design-language.md, section 8.
const WIDE: Pixels = px(900.);
/// How often the counters change while a scan runs.
const COUNT_EVERY: Duration = Duration::from_millis(100);
const MB: u64 = 1 << 20;
const YEAR: i64 = 365 * 86_400 + 86_400 / 4;
/// Folders in the menu of a breadcrumb.
const MOST_CRUMBS: usize = 40;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

/// Which files count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Filter {
    /// Only files with at least this many bytes.
    at_least: u64,
    /// Only files that nobody changed for this many years.
    years: i64,
}

impl Filter {
    /// "All files", "Over 1 GB", "Not changed for 3 years".
    fn name(self) -> String {
        let size = match self.at_least {
            0 => None,
            bytes if bytes >= 1024 * MB => Some("Over 1 GB"),
            _ => Some("Over 100 MB"),
        };
        let age = match self.years {
            0 => None,
            1 => Some("not changed for 1 year"),
            _ => Some("not changed for 3 years"),
        };
        match (size, age) {
            (None, None) => "All files".into(),
            (Some(size), None) => size.into(),
            (None, Some(age)) => format!("N{}", &age[1..]),
            (Some(size), Some(age)) => format!("{size}, {age}"),
        }
    }
}

/// The scan of a place, and what is listening to it.
struct Run {
    scan: Scan,
    status: Status,
    /// All of the place was read once. What follows are updates.
    was_complete: bool,
    /// The place isn't there any more, and nobody has found it again since. The scan still has the tree of what was there.
    is_gone: bool,
    _follow: Task<()>,
}

/// What is selected as soon as it is known.
enum Next {
    Item(Location),
    /// The folder that the person came out of, or what shows it.
    CameFrom(Location),
}

/// A tab that shows what takes up space. See the [crate](crate).
pub struct StorageTab {
    backends: Backends,
    places: Arc<dyn Places>,
    format: Arc<dyn Format>,
    drives: Entity<Drives>,
    workbench: WeakEntity<Workbench>,
    /// Of the map.
    focus: FocusHandle,
    /// Of the button that is there instead of tiles: "Try again".
    message_focus: FocusHandle,

    /// Where the tab was. `None` is the page with the drives.
    spots: Vec<Option<Location>>,
    current: usize,
    /// What to scan first, when that is more than the place that is shown.
    root: Option<Location>,
    run: Option<Run>,
    /// Looks for the last scan of the place before there is a `run`.
    opening: Option<Task<()>>,
    counting: Option<Task<()>>,

    filter: Filter,
    /// What the person chose. See [`StorageTab::by`].
    by: SizeBy,
    list: ListOf,

    picture: Entity<Picture>,
    header: Entity<Header>,
    map: Entity<MapView>,
    side: Entity<SideList>,
    start: Entity<Start>,

    /// The board that is being made, and whether something changed since it was begun.
    making: Option<Task<()>>,
    make_again: bool,
    /// The scan has news that the board doesn't show, because the tab is in the background.
    is_stale: bool,
    /// The scan knows no folder at the place that is shown.
    is_gone: bool,

    picked: Option<Picked>,
    /// Finds out whether deleting the selected item needs a question.
    asking: Option<Task<()>>,
    /// The item that the person said to delete although not all of it is on the screen.
    agreed: Option<Location>,
    /// What the question about that has to say, when somebody else asks it.
    warning: Option<SharedString>,
    /// What to select once the board is there.
    pick_next: Option<Next>,
    is_active: bool,
    is_wide: bool,
}

/// The selected item.
#[derive(Clone)]
struct Picked {
    node: NodeId,
    generation: u32,
    item: SelectedItem,
    in_use_by_windows: bool,
}

impl EventEmitter<TabEvent> for StorageTab {}

impl Focusable for StorageTab {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.place() {
            Some(_) => self.focus.clone(),
            None => self.start.focus_handle(cx),
        }
    }
}

impl StorageTab {
    pub(crate) fn new(
        request: &TabRequest,
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shared = Shared::get(cx);
        let (backends, places) = (shared.backends.clone(), shared.places.clone());
        let (format, drives, by) = (shared.format.clone(), shared.drives.clone(), shared.by);
        let focus = cx.focus_handle().tab_stop(true);
        let picture = cx.new(|_| Picture::default());
        let header = cx.new(|cx| Header::new(picture.clone(), format.clone(), cx));
        let map = cx.new(|cx| MapView::new(picture.clone(), format.clone(), focus.clone(), cx));
        let side = cx.new(|cx| SideList::new(picture.clone(), cx));
        let start = cx.new(|cx| Start::new(drives.clone(), format.clone(), cx));

        cx.subscribe_in(&map, window, |this, _, event, window, cx| match event {
            MapEvent::Select(target) => this.select(*target, cx),
            MapEvent::Open(target) => this.open(*target, window, cx),
            MapEvent::Menu { at, by_keyboard } => this.show_menu(*at, *by_keyboard, window, cx),
        })
        .detach();
        cx.subscribe_in(&side, window, |this, _, event, window, cx| match event {
            SideEvent::Select(node) => this.select(Some(Target::Item(*node)), cx),
            SideEvent::Open(node) => this.open(Target::Item(*node), window, cx),
            SideEvent::Menu { at, by_keyboard } => this.show_menu(*at, *by_keyboard, window, cx),
            SideEvent::Show(list) => {
                this.list = *list;
                this.make_board(cx);
            }
        })
        .detach();
        cx.subscribe_in(&start, window, |this, _, Chosen(place), window, cx| {
            this.go(Some(place.clone()), window, cx);
        })
        .detach();
        cx.subscribe_in(&header, window, |this, _, event, window, cx| match event {
            HeaderEvent::ShowUnreadable => this.show_unreadable(window, cx),
        })
        .detach();
        // Names and free space come after the tab did.
        cx.observe(&drives, |this, _, cx| {
            this.update_words(cx);
            cx.emit(TabEvent::Title);
            cx.emit(TabEvent::Location);
        })
        .detach();
        // Hundreds of megabytes of names are not given back on the main thread.
        cx.on_release(|this, cx| {
            let run = this.run.take();
            cx.background_spawn(async move { drop(run) }).detach();
            this.picture
                .update(cx, |picture, cx| picture.set_board(None, cx));
        })
        .detach();

        let place = request.location.clone().filter(can_show);
        let pick_next = place
            .as_ref()
            .zip(request.select.as_ref())
            .and_then(|(place, name)| place.child(name, Kind::File))
            .map(Next::Item);
        Self {
            backends,
            places,
            format,
            drives,
            workbench,
            focus,
            message_focus: cx.focus_handle().tab_stop(true),
            spots: vec![place],
            current: 0,
            root: saved_root(request.state.as_ref()),
            run: None,
            opening: None,
            counting: None,
            filter: Filter::default(),
            by,
            list: ListOf::default(),
            picture,
            header,
            map,
            side,
            start,
            making: None,
            make_again: false,
            is_stale: false,
            is_gone: false,
            picked: None,
            asking: None,
            agreed: None,
            warning: None,
            pick_next,
            is_active: false,
            is_wide: true,
        }
    }

    // Where the tab is.

    fn place(&self) -> Option<&Location> {
        self.spots.get(self.current)?.as_ref()
    }

    /// The place as `Local Disk (C:)` or `Users`.
    fn name_of(&self, place: &Location, cx: &App) -> String {
        self.drives.read(cx).name_of(place)
    }

    /// What is measured here. S3 has one size only, and what the person chose is kept for the next drive.
    fn by(&self) -> SizeBy {
        match self.place() {
            Some(_) if !self.has_two_sizes() => SizeBy::Content,
            _ => self.by,
        }
    }

    fn has_two_sizes(&self) -> bool {
        self.place().is_some_and(|place| place.local().is_some())
    }

    /// Goes to a place, or to the list of drives, as another step of the history.
    fn go(&mut self, to: Option<Location>, window: &mut Window, cx: &mut Context<Self>) {
        if same_place(self.place(), to.as_ref()) {
            return;
        }
        let from = self.current;
        self.spots.truncate(from + 1);
        self.spots.push(to);
        self.arrive(from, from + 1, window, cx);
    }

    /// Goes to another step of the history.
    fn go_back_to(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) {
        if step < self.spots.len() && step != self.current {
            self.arrive(self.current, step, window, cx);
        }
    }

    fn arrive(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focus.is_focused(window)
            || self.message_focus.is_focused(window)
            || self.start.read(cx).has_focus(window)
            || self.side.read(cx).has_focus(window);
        let from = self.spots[from].clone();
        self.current = to;
        self.is_gone = false;
        let zoom = self.zoom_from(from.as_ref(), window, cx);
        self.map.update(cx, |map, _| map.zoom_next(zoom));
        // Coming out of a folder leaves it selected, so the person sees where they were.
        let from = from.filter(|from| {
            self.place()
                .is_some_and(|place| from.names_below(place).is_some())
        });
        self.pick_next = from.map(Next::CameFrom);
        self.set_picked(None, cx);
        self.picture.update(cx, |picture, cx| {
            picture.show_all_categories(cx);
        });
        self.show_place(cx);
        if had_focus {
            window.focus(&self.focus_handle(cx), cx);
        }
        for event in [TabEvent::Title, TabEvent::Location, TabEvent::Commands] {
            cx.emit(event);
        }
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// The movement from the old place to the new one, when one is inside the other. The keyboard moves nothing.
    fn zoom_from(&self, old: Option<&Location>, window: &Window, cx: &App) -> Option<Zoom> {
        if window.last_input_was_keyboard() || cx.reduce_motion() {
            return None;
        }
        let (old, new) = (old?, self.place()?);
        let tree = &self.picture.read(cx).board()?.tree;
        if new.names_below(old).is_some() {
            tree.find(new).map(Zoom::Into)
        } else {
            old.names_below(new)?;
            tree.find(old).map(Zoom::OutOf)
        }
    }

    /// Makes the board of the place, after starting a scan if the one there is doesn't know it.
    fn show_place(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.place().cloned() else {
            self.drives.update(cx, |drives, cx| drives.refresh(cx));
            return;
        };
        let name = self.name_of(&place, cx);
        self.map.update(cx, |map, cx| {
            map.name = format!("Map of {name}").into();
            cx.notify();
        });
        let known = self.run.as_ref();
        if known.is_some_and(|run| place.names_below(run.scan.root()).is_some()) {
            self.make_board(cx);
        } else {
            let root = self.root.take();
            let root = root.filter(|root| place.names_below(root).is_some());
            self.scan(root.unwrap_or(place), cx);
        }
        self.update_words(cx);
    }

    #[cfg(test)]
    fn board<'a>(&self, cx: &'a App) -> Option<&'a Arc<Board>> {
        self.picture.read(cx).board()
    }

    #[cfg(test)]
    fn words<'a>(&self, cx: &'a App) -> &'a Words {
        self.header.read(cx).words()
    }

    // The scan.

    fn scan(&mut self, root: Location, cx: &mut Context<Self>) {
        let old = self.run.take();
        cx.background_spawn(async move { drop(old) }).detach();
        self.making = None;
        self.is_gone = false;
        self.picture
            .update(cx, |picture, cx| picture.set_board(None, cx));
        let Some(cache) = Shared::get(cx).cache.clone() else {
            self.begin(root, None, cx);
            return;
        };
        let place = root.clone();
        let saved = cx
            .background_executor()
            .spawn_blocking(move || cache.read(&place));
        self.opening = Some(cx.spawn(async move |this, cx| {
            let saved = saved.await;
            this.update(cx, |this, cx| {
                this.opening = None;
                this.begin(root, saved, cx);
            })
            .ok();
        }));
    }

    /// Reads a place. With the last scan of it, that is on the map until this one is done.
    fn begin(&mut self, root: Location, saved: Option<Saved>, cx: &mut Context<Self>) {
        let (wake, mut woken) = mpsc::unbounded();
        let notify = move || _ = wake.unbounded_send(());
        let was_complete = saved.is_some();
        let places = self.places.clone();
        let scan = match saved {
            Some(saved) => Scan::resume(&self.backends, places, saved, notify),
            None => Scan::start(&self.backends, places, root, notify),
        };
        let follow = cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                while woken.try_recv().is_ok() {}
                if this.update(cx, Self::has_news).is_err() {
                    return;
                }
            }
        });
        self.run = Some(Run {
            status: scan.status(),
            scan,
            was_complete,
            is_gone: false,
            _follow: follow,
        });
        if was_complete {
            self.make_board(cx);
        }
        self.update_words(cx);
        self.count(cx);
        cx.emit(TabEvent::Commands);
        cx.notify();
    }

    /// Writes a complete scan to disk for the next visit.
    fn keep(&self, cx: &mut Context<Self>) {
        let saved = self.run.as_ref().and_then(|run| run.scan.saved());
        if let (Some(saved), Some(cache)) = (saved, Shared::get(cx).cache.clone()) {
            cx.background_executor()
                .spawn_blocking(move || cache.write(&saved))
                .detach();
        }
    }

    /// The scan has another tree, or is in another phase.
    fn has_news(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &mut self.run else { return };
        let before = std::mem::replace(&mut run.status, run.scan.status());
        let phase_changed = before.phase != run.status.phase;
        let is_complete = run.status.phase == Phase::Done;
        run.was_complete |= is_complete;
        run.is_gone = match &run.status.phase {
            Phase::Failed(error) => error.kind() == ErrorKind::NotFound,
            // Trying again tells nothing before it is over.
            Phase::Scanning | Phase::Updating => run.is_gone,
            Phase::Done | Phase::Stopped => false,
        };
        let root = run.scan.root().clone();
        if let Some(volume) = run.status.volume.clone() {
            self.drives
                .update(cx, |drives, cx| drives.set_volume(&root, volume, cx));
        }
        self.make_board(cx);
        self.update_words(cx);
        self.count(cx);
        if phase_changed {
            if is_complete {
                self.keep(cx);
            }
            // "Refresh" beside the address is off while a scan runs.
            cx.emit(TabEvent::Location);
            cx.emit(TabEvent::Commands);
            cx.notify();
        }
    }

    /// Keeps the counters going while the first scan runs and somebody can see them.
    fn count(&mut self, cx: &mut Context<Self>) {
        if !self.is_active || !self.is_in(&Phase::Scanning) {
            self.counting = None;
            return;
        }
        if self.counting.is_some() {
            return;
        }
        self.counting = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(COUNT_EVERY).await;
                let goes_on = this.update(cx, |this, cx| {
                    let Some(run) = &mut this.run else {
                        return false;
                    };
                    let status = run.scan.status();
                    // The end is told by the scan itself, with the last tree.
                    if status.phase == Phase::Scanning {
                        run.status = status;
                        this.update_words(cx);
                    }
                    this.is_active && this.is_in(&Phase::Scanning)
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    fn is_in(&self, phase: &Phase) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.status.phase == *phase)
    }

    /// Makes the board again, on a background thread. While one is being made, once more after it.
    fn make_board(&mut self, cx: &mut Context<Self>) {
        let (Some(run), Some(place)) = (&self.run, self.place()) else {
            return;
        };
        if !self.is_active {
            self.is_stale = true;
            return;
        }
        if run.is_gone {
            // What was there would look as if it still were.
            self.making = None;
            self.make_again = false;
            self.is_stale = false;
            self.show_board(None, cx);
            return;
        }
        if self.making.is_some() {
            self.make_again = true;
            return;
        }
        let years_ago = |years| {
            let now = Time::now().unix_seconds().unwrap_or(0);
            Time::from_unix(now - years * YEAR, 0)
        };
        let order = Order {
            tree: run.scan.tree(),
            place: place.clone(),
            show: Show {
                by: self.by(),
                at_least: self.filter.at_least,
                unchanged_since: (self.filter.years > 0).then(|| years_ago(self.filter.years)),
            },
            list: self.list,
            name: self.name_of(place, cx).into(),
            used: self.volume(cx).map(|volume| volume.total - volume.free),
        };
        let (place, format) = (place.clone(), self.format.clone());
        self.is_stale = false;
        let board = cx.background_spawn(async move {
            let board = Board::new(&order, &*format).map(Arc::new);
            drop(order);
            board
        });
        self.making = Some(cx.spawn(async move |this, cx| {
            let board = board.await;
            this.update(cx, |this, cx| {
                this.making = None;
                if same_place(this.place(), Some(&place)) {
                    this.show_board(board, cx);
                }
                if std::mem::take(&mut this.make_again) {
                    this.make_board(cx);
                }
            })
            .ok();
        }));
    }

    fn show_board(&mut self, board: Option<Arc<Board>>, cx: &mut Context<Self>) {
        let picked = board.as_ref().and_then(|board| self.find_picked(board));
        self.is_gone = board.is_none();
        self.picture
            .update(cx, |picture, cx| picture.set_board(board, cx));
        match picked {
            Some(node) => self.select(Some(Target::Item(node)), cx),
            None if self.picked.is_some() => self.select(None, cx),
            None => {}
        }
        self.update_words(cx);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// The selected item on a new board, if it is still shown there.
    fn find_picked(&mut self, board: &Board) -> Option<NodeId> {
        if let Some(next) = &self.pick_next {
            let found = match next {
                Next::Item(item) => board.tree.find(item),
                Next::CameFrom(folder) => {
                    let folder = board.tree.find(folder);
                    folder.map(|folder| board.shown_for(folder))
                }
            };
            if let Some(found) = found {
                self.pick_next = None;
                return Some(found).filter(|found| board.shows(*found));
            }
            if self.is_in(&Phase::Done) {
                self.pick_next = None;
            }
        }
        let picked = self.picked.as_ref()?;
        let is_same_tree = picked.generation == board.tree.generation();
        let found = if is_same_tree && board.tree.is_live(picked.node) {
            Some(picked.node)
        } else {
            board.tree.find(&picked.item.location)
        };
        // A filter, another list or a new tree can hide what was selected.
        found.filter(|found| board.shows(*found))
    }

    /// Room on the drive, when all of it is shown.
    fn volume(&self, cx: &App) -> Option<VolumeInfo> {
        let place = self.place()?;
        let root = place.local().filter(|path| path.is_root())?;
        let run = self.run.as_ref()?;
        let known = run.status.volume.clone();
        known
            .or_else(|| self.drives.read(cx).volume(root).cloned())
            .filter(|volume| volume.total >= volume.free)
    }

    fn update_words(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.place() else { return };
        let Some(run) = &self.run else {
            // For the moment that it takes to look for the last scan.
            let words = Words {
                headline: self.name_of(place, cx).into(),
                ..Words::default()
            };
            self.header
                .update(cx, |header, cx| header.set_words(words, cx));
            return;
        };
        let status = &run.status;
        let format = &*self.format;
        let board = self.picture.read(cx).board();
        let by = board.map_or(self.by(), |board| board.show.by);
        // What is in use on a drive is about room. How many bytes the files have can't be compared with that.
        let volume = self
            .volume(cx)
            .filter(|_| by == SizeBy::OnDisk && !run.is_gone);
        let root = run.scan.root();
        let has_map = board.is_some_and(|board| board.total > 0);
        let headline = match (&status.phase, &volume) {
            (Phase::Scanning, _) => format!("Scanning {}\u{2026}", self.name_of(root, cx)),
            (Phase::Failed(_), _) if !has_map => self.name_of(place, cx),
            (_, Some(volume)) => {
                let used = format.size(volume.total - volume.free);
                format!("{used} used, {} free", format.size(volume.free))
            }
            _ => {
                let name = self.name_of(place, cx);
                match (board, place.local()) {
                    (None, _) => name,
                    (Some(board), Some(path)) if by == SizeBy::Content => {
                        let within = if path.is_root() { "on" } else { "in" };
                        format!("{} of files {within} {name}", board.total_text)
                    }
                    (Some(board), _) => format!("{} in {name}", board.total_text),
                }
            }
        };
        let is_over = matches!(status.phase, Phase::Done | Phase::Stopped);
        let unreadable = board.map_or(0, |board| board.unreadable_below);
        let missing = text::unreadable(unreadable, format).filter(|_| is_over);
        let facts = match &status.phase {
            // The map is still there, so there is no message in its place.
            Phase::Failed(error) if has_map => text::failure(&self.name_of(root, cx), error),
            _ => text::facts(status, by, run.was_complete, Time::now(), format),
        };
        let words = Words {
            headline: headline.into(),
            facts: facts.into(),
            missing: missing.map(Into::into),
            not_on_the_map: run
                .was_complete
                .then(|| text::not_on_the_map(unreadable, self.filter != Filter::default()).into()),
            busy: matches!(status.phase, Phase::Scanning | Phase::Updating),
            volume,
        };
        self.header
            .update(cx, |header, cx| header.set_words(words, cx));
    }

    // What is selected.

    fn select(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        self.picture
            .update(cx, |picture, cx| picture.select(target, cx));
        let picked = target.and_then(Target::item).and_then(|node| {
            let board = self.picture.read(cx).board()?;
            Some(Picked {
                node,
                generation: board.tree.generation(),
                item: SelectedItem {
                    location: board.tree.location(node)?,
                    entry: board.entry(node),
                },
                in_use_by_windows: board.is_in_use_by_windows(node),
            })
        });
        self.set_picked(picked, cx);
    }

    fn set_picked(&mut self, picked: Option<Picked>, cx: &mut Context<Self>) {
        let same = match (&self.picked, &picked) {
            (Some(old), Some(new)) => {
                old.item.location == new.item.location && old.item.entry == new.item.entry
            }
            (None, None) => true,
            _ => false,
        };
        if picked.is_none() {
            self.picture.update(cx, |picture, cx| {
                if let Some(Target::Item(_)) = picture.selected {
                    picture.select(None, cx);
                }
            });
        }
        self.picked = picked;
        if !same {
            self.asking = None;
            self.agreed = None;
            self.warning = None;
            cx.emit(TabEvent::Selection);
        }
    }

    /// The selected item.
    pub(crate) fn picked(&self) -> Option<&SelectedItem> {
        self.picked.as_ref().map(|picked| &picked.item)
    }

    fn picked_folder(&self) -> Option<&Location> {
        let item = self.picked()?;
        (item.entry.kind == Kind::Folder).then_some(&item.location)
    }

    /// The selected folder, or else the one that is shown.
    pub(crate) fn folder_to_rescan(&self) -> Option<&Location> {
        self.picked_folder().or(self.place())
    }

    /// The folder that "Open in new tab" opens.
    pub(crate) fn folder_to_open(&self) -> Option<&Location> {
        match self.picked() {
            Some(_) => self.picked_folder(),
            None => self.place(),
        }
    }

    pub(crate) fn can_rescan(&self) -> bool {
        self.place().is_some() && self.run.is_some() && !self.is_scanning()
    }

    pub(crate) fn is_scanning(&self) -> bool {
        self.is_in(&Phase::Scanning) || self.is_in(&Phase::Updating)
    }

    // What the commands do.

    /// Enter and a double click: into a folder, and to the folder of a file.
    fn open(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = self.picture.read(cx).board().cloned() else {
            return;
        };
        let (Target::Item(node) | Target::Rest(node)) = target;
        let Some(place) = board.tree.location(node) else {
            return;
        };
        if !board.tree.is_folder(node) {
            self.open_containing(&place, window, cx);
        } else if node != board.at {
            self.go(Some(place), window, cx);
        } else {
            // The small items of the folder that is shown. No map has room for them, but a list does.
            self.open_in_files(place, window, cx);
        }
    }

    /// Shows an item in a Files tab, selected.
    fn open_containing(&self, item: &Location, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = item.parent() else { return };
        let name = item.file_name();
        self.workbench
            .update(cx, |workbench, cx| {
                workbench.open_location(folder, name, OpenIn::NewTab, window, cx);
            })
            .ok();
    }

    fn on_open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder_to_open().cloned() {
            self.open_in_files(folder, window, cx);
        }
    }

    fn open_in_files(&self, folder: Location, window: &mut Window, cx: &mut Context<Self>) {
        self.workbench
            .update(cx, |workbench, cx| {
                workbench.open_location(folder, None, OpenIn::NewTab, window, cx);
            })
            .ok();
    }

    fn on_open_location(&mut self, _: &OpenLocation, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.picked().map(|item| item.location.clone()) {
            self.open_containing(&item, window, cx);
        }
    }

    fn rescan(&self) {
        if let Some(run) = self.run.as_ref().filter(|_| !self.is_scanning()) {
            run.scan.rescan();
        }
    }

    /// "Try again", for the place that is shown.
    fn try_again(&self) {
        let (Some(run), Some(place)) = (&self.run, self.place()) else {
            return;
        };
        if place.is_same(run.scan.root()) || matches!(run.status.phase, Phase::Failed(_)) {
            self.rescan();
        } else if !self.is_scanning() {
            run.scan.rescan_folder(place.clone());
        }
    }

    fn on_rescan_folder(&mut self, _: &RescanFolder, _: &mut Window, _: &mut Context<Self>) {
        if let (Some(run), Some(folder)) = (&self.run, self.folder_to_rescan()) {
            run.scan.rescan_folder(folder.clone());
        }
    }

    fn on_stop(&mut self, _: &StopScan, _: &mut Window, _: &mut Context<Self>) {
        if let Some(run) = &self.run {
            run.scan.stop();
        }
    }

    /// "Delete" goes to whoever has the files, after a question if it takes what the person can't see: the files that the
    /// filter hides in a folder, or an item without a tile or a row on the screen.
    fn on_delete(
        &mut self,
        action: &dyn Action,
        for_good: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let board = self.picture.read(cx).board().cloned();
        let (Some(picked), Some(board)) = (&self.picked, board) else {
            return cx.propagate();
        };
        let (node, item) = (picked.node, picked.item.location.clone());
        let agreed = self.agreed.take();
        if agreed.is_some_and(|agreed| agreed.is_same(&item)) {
            return cx.propagate();
        }
        self.warning = None;
        let has_hidden = board.is_filtered() && board.tree.is_folder(node);
        // Whoever deletes asks in these cases, with the name in the question. One is enough: that one also says what this
        // tab has to say.
        let is_asked_anyway =
            for_good || item.scheme() == Scheme::S3 || AppSettings::get(cx).confirm_recycle;
        let is_unseen = !is_asked_anyway && !self.is_on_screen(node, &board, cx);
        if !has_hidden && !is_unseen {
            return cx.propagate();
        }
        let (action, format) = (action.boxed_clone(), self.format.clone());
        let question = cx.background_spawn(async move {
            let name = board.tree.display(node);
            let hidden = has_hidden.then(|| board.hidden_in(node));
            match hidden.filter(|hidden| hidden.files > 0) {
                Some(hidden) => Some(text::delete_all_of(&name, hidden, &*format)),
                None if is_unseen => {
                    let folder = board.tree.parent(node).unwrap_or(NodeId::ROOT);
                    Some(text::delete_unseen(&name, &board.path_of(folder)))
                }
                None => None,
            }
        });
        self.asking = Some(cx.spawn_in(window, async move |this, cx| {
            let question = question.await;
            this.update_in(cx, |this, window, cx| {
                let Some((title, message)) = question else {
                    return this.delete(item, &*action, window, cx);
                };
                if is_asked_anyway {
                    this.delete(item, &*action, window, cx);
                    this.warning = Some(message.into());
                    return;
                }
                let this = cx.weak_entity();
                let dialog = Dialog::new("delete", title, "Delete")
                    .message(message)
                    .start_on_cancel()
                    .for_tab(cx.entity_id())
                    .on_answer(move |answer, window, cx| {
                        if answer == DialogAnswer::Primary {
                            this.update(cx, |this, cx| this.delete(item, &*action, window, cx))
                                .ok();
                        }
                    });
                show_dialog(dialog, window, cx);
            })
            .ok();
        }));
    }

    /// Lets a deletion go on, unless something else was selected in the meantime.
    fn delete(
        &mut self,
        item: Location,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .picked()
            .is_some_and(|picked| picked.location.is_same(&item))
        {
            self.agreed = Some(item);
            Workbench::run(action, window, cx);
        }
    }

    /// Whether an item has a tile or a row that is there now. A narrow window has no room for the list, and a small map
    /// has none for the smallest tiles.
    fn is_on_screen(&self, node: NodeId, board: &Board, cx: &App) -> bool {
        self.map.read(cx).has_tile(node, &board.tree) || self.is_wide && board.has_row(node)
    }

    pub(crate) fn items_deleted(&self, items: Arc<[Location]>) {
        if let Some(run) = &self.run {
            run.scan.remove_places(items);
        }
    }

    pub(crate) fn folders_changed(&self, folders: &[Location]) {
        if let Some(run) = &self.run {
            run.scan.refresh(folders.to_vec());
        }
    }

    /// The name of the button with the filter: "All files", and by which size when it isn't the usual one.
    fn filter_name(&self) -> String {
        let name = self.filter.name();
        match self.by {
            SizeBy::Content if self.has_two_sizes() => format!("{name}, by file size"),
            _ => name,
        }
    }

    fn set_filter(&mut self, filter: Filter, by: SizeBy, cx: &mut Context<Self>) {
        self.filter = filter;
        self.by = by;
        cx.global_mut::<Shared>().by = by;
        self.make_board(cx);
        cx.emit(TabEvent::Commands);
        cx.notify();
    }

    fn show_unreadable(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(board) = self.picture.read(cx).board().cloned() else {
            return;
        };
        // Finding them means looking at every folder there is.
        let folders = cx.background_spawn(async move {
            let tree = &board.tree;
            let mut folders: Vec<_> = unreadable_below(tree, board.at)
                .into_iter()
                .filter_map(|(node, why)| Some((tree.location(node)?.to_string(), why)))
                .collect();
            folders.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            folders
        });
        let format = self.format.clone();
        cx.spawn_in(window, async move |_, cx| {
            let folders = folders.await;
            cx.update(|window, cx| unreadable::show(folders, &*format, window, cx))
                .ok();
        })
        .detach();
    }

    fn show_menu(
        &mut self,
        at: Point<Pixels>,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let options = MenuOptions {
            name: "Item".into(),
            placement: Placement::At(at),
            by_keyboard,
        };
        // The entries ask this tab whether they apply, so it must not be in the middle of something.
        window.defer(cx, move |window, cx| {
            let Some(entries) = menu_entries(&this, window, cx) else {
                return;
            };
            show_menu(entries, options, window, cx);
        });
    }

    fn in_the_middle(
        &self,
        first: String,
        second: Option<String>,
        button: Option<Button>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(metrics::SPACE_S)
            .type_body(&theme.fonts)
            .child(
                div()
                    .control("storage.message", Role::Label, first.clone())
                    .text_center()
                    .text_color(colors.text_fill_color_primary)
                    .child(Sentence::new(first)),
            )
            .children(second.map(|second| {
                div()
                    .text_center()
                    .text_color(colors.text_fill_color_secondary)
                    .child(second)
            }))
            .children(button.map(|button| div().pt(metrics::SPACE_XS).child(button)))
    }

    /// What is said instead of a map without tiles.
    fn message(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let run = self.run.as_ref()?;
        let place = self.place()?;
        let this = cx.weak_entity();
        let try_again = || {
            let this = this.clone();
            Button::new("storage.tryagain", "Try again")
                .disabled(self.is_scanning())
                .track_focus(&self.message_focus)
                .on_press(move |_, _, cx| {
                    this.update(cx, |this, _| this.try_again()).ok();
                })
        };
        let gone = Error::new(ErrorKind::NotFound);
        let board = self.picture.read(cx).board();
        let failed = match &run.status.phase {
            Phase::Failed(error) if board.is_none_or(|board| board.total == 0) => Some(error),
            _ => run.is_gone.then_some(&gone),
        };
        if let Some(error) = failed {
            let name = self.name_of(run.scan.root(), cx);
            let why = text::failure(&name, error);
            return Some(self.in_the_middle(why, None, Some(try_again()), cx));
        }
        if self.is_in(&Phase::Scanning) {
            return None;
        }
        let Some(board) = board else {
            if !self.is_gone {
                return None;
            }
            let name = self.name_of(place, cx);
            let why = text::failure(&name, &gone);
            return Some(self.in_the_middle(why, None, Some(try_again()), cx));
        };
        if board.overview.size() > 0 {
            return None;
        }
        if board.total > 0 {
            if self.filter == Filter::default() {
                return None; // the board without the filter is on its way
            }
            let this = this.clone();
            let by = self.by;
            let button = Button::new("storage.showall", "Show all files")
                .track_focus(&self.message_focus)
                .on_press(move |_, _, cx| {
                    this.update(cx, |this, cx| this.set_filter(Filter::default(), by, cx))
                        .ok();
                });
            let sentence = text::nothing_left(&self.filter.name());
            return Some(self.in_the_middle(sentence, None, Some(button), cx));
        }
        if let Some(kind) = board.unreadable {
            let why = text::failure(&self.name_of(place, cx), &Error::new(kind));
            return Some(self.in_the_middle(why, None, Some(try_again()), cx));
        }
        let first = if board.tree.children(board.at).next().is_none() {
            "This folder is empty."
        } else {
            "Nothing in this folder takes up space on this drive."
        };
        Some(self.in_the_middle(first.into(), None, None, cx))
    }
}

/// Whether both are the same place, or both the list of drives.
fn same_place(a: Option<&Location>, b: Option<&Location>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.is_same(b),
        (None, None) => true,
        _ => false,
    }
}

/// The menu of a tile and of a row: ux-spec.md, section 12.
fn menu_entries(tab: &WeakEntity<StorageTab>, window: &Window, cx: &App) -> Option<Vec<MenuEntry>> {
    let workbench = Workbench::of(window, cx)?;
    let scope = workbench.read(cx).command_scope(window, cx);
    let item = tab.upgrade()?.read(cx).picked().cloned();
    let command = |id: &str| MenuItem::command(id, &scope, cx).map(MenuEntry::from);
    let mut groups: Vec<Vec<MenuEntry>> = Vec::new();
    match &item {
        Some(item) if item.entry.kind == Kind::Folder => {
            let (tab, place) = (tab.clone(), item.location.clone());
            let open = MenuItem::new("menu.open", "Open")
                .icon(IconName::Folder)
                .shortcut(Some("Enter"))
                .on_choose(move |window, cx| {
                    tab.update(cx, |tab, cx| tab.go(Some(place.clone()), window, cx))
                        .ok();
                });
            groups.push(
                [
                    Some(open.into()),
                    command("storage.open"),
                    command("storage.open_location"),
                ]
                .into_iter()
                .chain([command("files.quick_look")])
                .flatten()
                .collect(),
            );
            groups.push(command("storage.rescan_folder").into_iter().collect());
        }
        Some(_) => groups.push(
            [
                command("storage.open_location"),
                command("files.quick_look"),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ),
        None => {
            groups.push(command("storage.open").into_iter().collect());
            groups.push(command("storage.rescan").into_iter().collect());
        }
    }
    if item.is_some() {
        groups.push(command("files.delete").into_iter().collect());
        groups.push(
            [command("files.copy_path"), command("files.properties")]
                .into_iter()
                .flatten()
                .collect(),
        );
    }
    Some(join(groups))
}

/// Groups with lines between them.
fn join(groups: Vec<Vec<MenuEntry>>) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        entries.extend(group);
    }
    entries
}

/// "All files": by size, by age, and which size is meant.
fn filter_menu(tab: &StorageTab, this: WeakEntity<StorageTab>) -> Vec<MenuEntry> {
    let (filter, by) = (tab.filter, tab.by);
    let choice = |id: &'static str, name: &'static str, on: bool, filter: Filter, by: SizeBy| {
        let this = this.clone();
        let item = MenuItem::new(id, name)
            .kind(MenuItemKind::Radio(on))
            .on_choose(move |_, cx| {
                this.update(cx, |tab, cx| tab.set_filter(filter, by, cx))
                    .ok();
            });
        MenuEntry::from(item)
    };
    let size = |id, name, at_least| {
        let to = Filter { at_least, ..filter };
        choice(id, name, filter.at_least == at_least, to, by)
    };
    let age = |id, name, years| {
        let to = Filter { years, ..filter };
        choice(id, name, filter.years == years, to, by)
    };
    let mut entries = vec![
        size("anysize", "Any size", 0),
        size("over100mb", "Over 100 MB", 100 * MB),
        size("over1gb", "Over 1 GB", 1024 * MB),
        MenuEntry::Separator,
        age("anyage", "Any age", 0),
        age("unchanged1year", "Not changed for 1 year", 1),
        age("unchanged3years", "Not changed for 3 years", 3),
    ];
    if tab.has_two_sizes() {
        entries.extend([
            MenuEntry::Separator,
            choice(
                "sizeondisk",
                "Size on disk",
                by == SizeBy::OnDisk,
                filter,
                SizeBy::OnDisk,
            ),
            choice(
                "filesize",
                "File size",
                by == SizeBy::Content,
                filter,
                SizeBy::Content,
            ),
        ]);
    }
    entries
}

impl TabItem for StorageTab {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, cx: &App) -> SharedString {
        let Some(place) = self.place() else {
            return "Storage".into();
        };
        let drive = place.local().filter(|path| path.is_root());
        match drive.and_then(|path| path.drive_letter()) {
            Some(letter) => format!("Storage ({letter}:)").into(),
            None => format!("Storage ({})", self.name_of(place, cx)).into(),
        }
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Storage.into()
    }

    fn full_title(&self, cx: &App) -> SharedString {
        match self.place() {
            Some(place) => {
                format!("Storage of {}", describe(place, &self.name_of(place, cx))).into()
            }
            None => "Storage".into(),
        }
    }

    fn location(&self, _: &App) -> Option<Location> {
        self.place().cloned()
    }

    fn selection(&self, _: &App) -> TabSelection {
        let Some(item) = self.picked().cloned() else {
            return TabSelection::default();
        };
        let items = item.clone();
        TabSelection::new(Some(item), true, 1, move || vec![items.clone()])
            .with_warning(self.warning.clone())
    }

    fn address(&self, cx: &App) -> Option<Address> {
        let mut crumbs = vec![Crumb {
            name: "Storage".into(),
            has_menu: true,
            location: None,
        }];
        let Some(place) = self.place() else {
            return Some(Address {
                crumbs,
                text: "Storage".into(),
            });
        };
        crumbs.extend(folders_to(place).into_iter().map(|folder| Crumb {
            name: self.name_of(&folder, cx).into(),
            has_menu: true,
            location: Some(folder),
        }));
        Some(Address {
            crumbs,
            text: place.to_string().into(),
        })
    }

    /// The map and the list of the largest items need the width, and Quick Look shows what is in a tile.
    fn has_preview_pane(&self) -> bool {
        false
    }

    fn navigation(&self, _: &App) -> Navigation {
        Navigation {
            back: self.current > 0,
            forward: self.current + 1 < self.spots.len(),
            up: self.place().is_some(),
            refresh: self.can_rescan(),
        }
    }

    fn history(&self, cx: &App) -> History {
        let entry = |spot: &Option<Location>| HistoryEntry {
            name: match spot {
                Some(place) => self.name_of(place, cx).into(),
                None => "Storage".into(),
            },
            icon: IconName::Storage.into(),
        };
        History {
            entries: self.spots.iter().map(entry).collect(),
            current: self.current,
        }
    }

    fn navigate(&mut self, to: NavigateTo, window: &mut Window, cx: &mut Context<Self>) {
        match to {
            NavigateTo::Back => self.go_back_to(self.current.saturating_sub(1), window, cx),
            NavigateTo::Forward => self.go_back_to(self.current + 1, window, cx),
            NavigateTo::History(step) => self.go_back_to(step, window, cx),
            NavigateTo::Up => {
                let up = self.place().and_then(Location::parent).filter(can_show);
                self.go(up, window, cx);
            }
            NavigateTo::Refresh => self.rescan(),
            NavigateTo::Crumb(0) => self.go(None, window, cx),
            NavigateTo::Crumb(crumb) => {
                let folder = self
                    .place()
                    .and_then(|place| folders_to(place).into_iter().nth(crumb - 1));
                if folder.is_some() {
                    self.go(folder, window, cx);
                }
            }
        }
    }

    fn open_here(
        &mut self,
        request: &TabRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let place = request.location.clone();
        if place.as_ref().is_some_and(|place| !can_show(place)) {
            return false;
        }
        let select = place
            .as_ref()
            .zip(request.select.as_ref())
            .and_then(|(place, name)| place.child(name, Kind::File));
        let is_here = same_place(self.place(), place.as_ref());
        self.go(place, window, cx);
        if select.is_some() {
            self.pick_next = select.map(Next::Item);
        }
        // No other board is on its way then.
        if is_here
            && let Some(board) = self.picture.read(cx).board().cloned()
            && let Some(node) = self.find_picked(&board)
        {
            self.select(Some(Target::Item(node)), cx);
        }
        true
    }

    fn crumb_menu(
        &mut self,
        crumb: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<MenuEntry>> {
        let this = cx.weak_entity();
        let entry =
            move |id: String, name: String, size: Option<String>, on: bool, to: Location| {
                let this = this.clone();
                let item = MenuItem::new(id, name)
                    .shortcut(size)
                    .on_choose(move |window, cx| {
                        this.update(cx, |this, cx| this.go(Some(to.clone()), window, cx))
                            .ok();
                    });
                MenuEntry::from(match on {
                    true => item.kind(MenuItemKind::Radio(true)),
                    false => item.icon(IconName::Folder),
                })
            };
        let Some(place) = self.place().cloned() else {
            return Task::ready(Vec::new());
        };
        let path = folders_to(&place);
        let next = path.get(crumb).cloned();
        let is_next = move |place: &Location| next.as_ref().is_some_and(|next| next.is_same(place));
        if crumb == 0 {
            let drives = self.drives.read(cx);
            let known = drives.list().unwrap_or(&[]).iter();
            return Task::ready(
                known
                    .map(|drive| {
                        let place = Location::Local(drive.root.clone());
                        let name = drives.name_of(&place);
                        entry(name.clone(), name, None, is_next(&place), place)
                    })
                    .collect(),
            );
        }
        let (Some(folder), Some(run)) = (path.get(crumb - 1).cloned(), &self.run) else {
            return Task::ready(Vec::new());
        };
        let (tree, by, format) = (run.scan.tree(), self.by(), self.format.clone());
        let found = cx.background_spawn(async move {
            let Some(folder) = tree.find(&folder) else {
                return Vec::new();
            };
            let inside = tree.children_by_size(folder, by).into_iter();
            inside
                .filter(|node| tree.is_folder(*node))
                .take(MOST_CRUMBS)
                .filter_map(|node| {
                    let size = format.size(by.of(tree.usage(node)));
                    let name = tree.display(node).into_owned();
                    Some((name, size, tree.location(node)?))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |_, _| {
            let found = found.await.into_iter();
            found
                .map(|(name, size, place)| {
                    entry(name.clone(), name, Some(size), is_next(&place), place)
                })
                .collect()
        })
    }

    fn command_bar(&self, _: &App) -> CommandBarLayout {
        let entries = |scope: &CommandScope, cx: &App| {
            let Some(tab) = scope.tab_as::<StorageTab>() else {
                return Vec::new();
            };
            filter_menu(tab.read(cx), tab.downgrade())
        };
        let more = |scope: &CommandScope, cx: &App| {
            let command = |id: &str| MenuItem::command(id, scope, cx).map(MenuEntry::from);
            let group = |ids: &[&str]| ids.iter().filter_map(|id| command(id)).collect();
            join(vec![
                group(&["files.undo", "files.redo"]),
                group(&["storage.open", "storage.rescan_folder"]),
                group(&["files.copy_path", "terminal.new"]),
                group(&["files.properties"]),
                group(&["tabs.side", "settings.open"]),
            ])
        };
        CommandBarLayout {
            items: vec![
                BarItem::labelled("storage.rescan"),
                BarItem::labelled("storage.stop"),
                BarItem::Divider,
                BarItem::labelled("storage.open_location"),
                BarItem::icon("files.delete"),
                BarItem::Divider,
                BarItem::Menu(BarMenu {
                    automation_id: "commands.filter".into(),
                    name: self.filter_name().into(),
                    icon: IconName::Filter.into(),
                    enabled: self.place().is_some(),
                    entries: Rc::new(entries),
                }),
            ],
            more: Some(Rc::new(more)),
            end: Vec::new(),
        }
    }

    fn refusal(&self, command: &str, _: &App) -> Option<SharedString> {
        let deletes = matches!(command, "files.delete" | "files.delete_permanently");
        let picked = self.picked.as_ref().filter(|_| deletes)?;
        picked
            .in_use_by_windows
            .then(|| "Windows uses this file. Change its size in Windows Settings.".into())
    }

    fn status(&self, cx: &App) -> Vec<StatusText> {
        let picture = self.picture.read(cx);
        let Some(board) = picture.board().filter(|_| self.place().is_some()) else {
            return Vec::new();
        };
        let mut texts = vec![StatusText {
            id: "count".into(),
            text: format!("{} in {}", board.total_text, board.files_text).into(),
        }];
        if let Some(item) = self.picked() {
            let size = match self.by() {
                SizeBy::OnDisk => item.entry.allocated.unwrap_or(item.entry.size),
                SizeBy::Content => item.entry.size,
            };
            texts.push(StatusText {
                id: "selection".into(),
                text: format!("1 item selected, {}", self.format.size(size)).into(),
            });
        }
        texts
    }

    fn save_state(&self, _: &App) -> Option<Value> {
        let root = self.run.as_ref().map(|run| run.scan.root());
        let root = root.or(self.root.as_ref());
        Some(match (self.place(), root) {
            // Only when it is around the place: going somewhere else doesn't begin a scan before the tab is looked at.
            (Some(place), Some(root))
                if !place.is_same(root) && place.names_below(root).is_some() =>
            {
                json!({ "root": root.to_key() })
            }
            _ => Value::Null,
        })
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_active == active {
            return;
        }
        self.is_active = active;
        self.count(cx);
        if !active {
            return;
        }
        match (self.place().is_some(), &self.run) {
            (true, Some(_)) if self.is_stale => self.make_board(cx),
            (true, Some(_)) => {}
            // The first look at this tab. The drives know what the place is called.
            (_, None) => {
                if self.place().is_some() {
                    self.drives.update(cx, |drives, cx| {
                        if drives.list().is_none() {
                            drives.refresh(cx);
                        }
                    });
                }
                self.show_place(cx);
            }
            (false, Some(_)) => self.show_place(cx),
        }
        self.update_words(cx);
    }
}

/// The folders from the top to a place, both included, as far as a scan can start there.
fn folders_to(place: &Location) -> Vec<Location> {
    let crumbs = place.breadcrumbs().into_iter();
    crumbs
        .map(|crumb| crumb.location)
        .filter(can_show)
        .collect()
}

/// The full path, except for a drive, which is known by its name.
fn describe(place: &Location, name: &str) -> String {
    match place.local() {
        Some(path) if path.is_root() && path.drive_letter().is_some() => name.into(),
        _ => place.to_string(),
    }
}

impl Render for StorageTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message = self.message(cx);
        if message.is_none() && self.message_focus.is_focused(window) {
            // Its button did what it was for. The keyboard goes on with the map.
            window.focus(&self.focus, cx);
        }
        let page = div()
            .size_full()
            .relative()
            .on_action(cx.listener(|this, _: &Rescan, _, _| this.rescan()))
            .on_action(cx.listener(Self::on_stop))
            .on_action(cx.listener(Self::on_rescan_folder))
            .on_action(cx.listener(Self::on_open_folder))
            .on_action(cx.listener(Self::on_open_location))
            .map(|page| {
                let commands = [("files.delete", false), ("files.delete_permanently", true)];
                commands.into_iter().fold(page, |page, (id, for_good)| {
                    // Another crate has them, so their types aren't known here.
                    let Some(command) = Command::find(id, cx) else {
                        return page;
                    };
                    let this = cx.weak_entity();
                    page.on_boxed_action(command.action(), move |action, window, cx| {
                        let asked = this.update(cx, |this, cx| {
                            this.on_delete(action, for_good, window, cx);
                        });
                        if asked.is_err() {
                            cx.propagate();
                        }
                    })
                })
            })
            .p(metrics::SPACE_L)
            .pt(metrics::SPACE_M)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S);
        let full = || StyleRefinement::default().size_full();
        if self.place().is_none() {
            return page.child(self.start.clone());
        }
        let this = cx.weak_entity();
        let is_wide = self.is_wide;
        let measure = canvas(
            move |bounds, window, cx| {
                let now = bounds.size.width >= WIDE;
                if now != is_wide {
                    // Not in the middle of drawing.
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.is_wide = now;
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        page.child(measure).child(self.header.clone()).child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(metrics::SPACE_M)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(self.map.clone())
                        .children(message),
                )
                .when(is_wide, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .w(side::WIDTH)
                            .h_full()
                            .child(self.side.clone().cached(full())),
                    )
                }),
        )
    }
}
