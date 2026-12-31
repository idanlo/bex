//! The tab: where it is, where it was, and what the window shows about it.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use bex_core::{
    Location, Name,
    dir::{GroupBy, Grouping, LoadState, Selection, Sort, SortBy, ViewOptions},
    entry::Kind,
    error::ErrorKind,
};
use bex_platform::{DriveKind, Format, IconOf, KnownFolder};
use bex_settings::{FolderView, NewTab, Settings, perf};
use bex_ui::{IconName, IconSource};
use bex_workbench::{
    Address, AppState, CommandBarLayout, History, HistoryEntry, MenuEntry, NavigateTo, Navigation,
    OpenIn, SearchScope, SearchState, SearchStep, SelectedItem, Spelling, StatusText, TabEvent,
    TabItem, TabRequest, TabSelection, Workbench,
};
use gpui::{
    AnyWindowHandle, App, Context, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, Pixels, Point, Render, SharedString, Styled as _, Task, WeakEntity, Window,
    div,
};
use serde_json::{Value, json};

use crate::{
    commands,
    drag_out::Fetching,
    elsewhere, header, home,
    icons::IconHandle,
    in_preview::{self, Behind},
    kept::Shelf,
    keys::TypeAhead,
    listing::{Check, Kept, Listing, Opened, Wake, next_wakes},
    look_ahead::LookAhead,
    messages, mouse,
    network::Sought,
    rename::Renaming,
    search::Search,
    shared::Shared,
    tips::Tip,
    work::{Expected, LateDelete, Leaving, looks_as_in},
};

/// The id of the tab kind. It is saved in the session.
pub const KIND: &str = "files";

/// Places one tab remembers.
const HISTORY: usize = 100;
/// The old list stays this long while the next folder is read, because most are ready by then.
const OLD_LIST: Duration = Duration::from_millis(100);
/// After this the waiting bar shows.
const WAITING_BAR: Duration = Duration::from_millis(300);
/// After this it says what it waits for.
const WAITING_TEXT: Duration = Duration::from_secs(5);

/// How long the current folder has taken so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slow {
    #[default]
    No,
    Bar,
    Text,
}

/// A place in the history.
struct Step {
    location: Location,
    kept: Kept,
    /// What was selected on Home or This PC.
    thing: Option<SharedString>,
    /// What was searched for when the person went on, probably to a result.
    searched: Option<SharedString>,
}

impl Step {
    fn new(location: Location, kept: Kept) -> Self {
        Self {
            location,
            kept,
            thing: None,
            searched: None,
        }
    }
}

/// The history as [`TabItem::save_state`] keeps it: the places, and which one the tab is at. A tab that has been nowhere
/// else needs none.
fn saved_history(history: &[Step], current: usize) -> Value {
    if history.len() < 2 {
        return Value::Null;
    }
    let places: Vec<String> = history.iter().map(|step| step.location.to_key()).collect();
    json!({ "history": places, "current": current })
}

/// The history of a tab that comes back. `None` when it had none, or when it is damaged or not the one of `location`:
/// the tab then starts there with nothing to go back to.
fn history_from(state: Option<&Value>, location: &Location) -> Option<(Vec<Step>, usize)> {
    let state = state?;
    let current = usize::try_from(state.get("current")?.as_u64()?).ok()?;
    let steps: Option<Vec<Step>> = state
        .get("history")?
        .as_array()?
        .iter()
        .map(|place| {
            Some(Step::new(
                Location::from_key(place.as_str()?)?,
                Kept::default(),
            ))
        })
        .collect();
    let steps = steps.filter(|steps| steps.len() <= HISTORY)?;
    (steps.get(current)?.location == *location).then_some((steps, current))
}

/// A tab with a folder, or with Home or This PC.
pub struct FilesTab {
    pub(crate) workbench: WeakEntity<Workbench>,
    pub(crate) focus_handle: FocusHandle,
    /// The buttons of the message in front of the list, as many as one has.
    pub(crate) message_stops: [FocusHandle; 4],
    /// Those of the line above the list, and the cross at its end.
    pub(crate) notice_stops: [FocusHandle; 3],
    history: Vec<Step>,
    current: usize,
    /// The open folder. `None` on Home and This PC, and before the tab was first looked at.
    pub(crate) listing: Option<Listing>,
    /// The folder before this one, drawn until the new one has rows. It answers to nothing any more.
    pub(crate) old: Option<Listing>,
    pub(crate) slow: Slow,
    /// Waits for the moments when a slow folder looks different.
    slowly: Option<Task<()>>,
    /// The folders the tab has been in, for the way back.
    pub(crate) shelf: Shelf<Listing>,
    /// The selected folder, read before somebody opens it.
    pub(crate) look_ahead: LookAhead,
    pub(crate) active: bool,
    /// How often Windows had told about drives when this tab looked last.
    arrivals: usize,
    /// When the window came to the front. The click that did it starts no rename.
    pub(crate) activated: Option<Instant>,
    pub(crate) page: home::Page,
    pub(crate) typed: TypeAhead,
    pub(crate) pointer: mouse::Pointer,
    pub(crate) columns: header::Columns,
    icon: IconHandle,
    shown_icon: Option<IconSource>,
    /// What the search box says. Only names with it are shown.
    pub(crate) search: Option<SharedString>,
    /// Where that is looked for. Stays while the tab goes from folder to folder.
    pub(crate) scope: SearchScope,
    /// What was found below the folder is in `listing`, and the folder in here.
    pub(crate) results: Option<Search>,
    /// The current place, while it isn't there.
    pub(crate) sought: Option<Sought>,
    /// The archive whose password was asked for when it was opened.
    pub(crate) asked_password: Option<Location>,
    /// How wide the list was when icons were drawn last.
    pub(crate) list_width: Pixels,
    /// It shows icons, and [`Pictures`](crate::pictures::Pictures) knows which.
    pub(crate) in_grid: bool,
    /// What Ctrl and the wheel have turned beyond the last whole step.
    pub(crate) zoomed: f32,
    /// Physical pixels in one of ours, when it was drawn last.
    pub(crate) scale: f32,
    pub(crate) window: AnyWindowHandle,
    /// The keyboard has come into the list from the search box, and the first result is still to be selected.
    pub(crate) enters_results: bool,
    /// Grows with everything the person selects.
    pub(crate) choices: usize,
    pub(crate) expected: Option<Expected>,
    pub(crate) leaving: Option<Leaving>,
    pub(crate) late_delete: Option<LateDelete>,
    /// When the comparison of a list from memory has found something else under a selected name.
    pub(crate) looks_new: Option<Instant>,
    /// What the status bar says about the copy that was opened last, until something else is selected.
    pub(crate) opened_copy: Option<SharedString>,
    /// Files of an archive that are being extracted for a drag.
    pub(crate) fetching: Option<Fetching>,
    pub(crate) renaming: Option<Renaming>,
    /// Waits to see whether a second click becomes a double click.
    pub(crate) second_click: Option<Task<()>>,
    /// The time between two clicks that still make a double click.
    pub(crate) double_click: Duration,
    /// What the pointer rests on.
    pub(crate) tip: Option<Tip>,
    /// The right button went down in the list.
    pub(crate) right_button: bool,
    /// Where the last context menu opened, in the window.
    pub(crate) menu_at: Point<Pixels>,
    /// This list is behind an item in the preview, and in no tab strip.
    pub(crate) behind: Option<Behind>,
    /// For the performance log: what the next frame shows for the first time.
    pub(crate) to_mark: Option<&'static str>,
}

impl EventEmitter<TabEvent> for FilesTab {}

impl Focusable for FilesTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FilesTab {
    pub(crate) fn new(
        request: &TabRequest,
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let location = request
            .location
            .clone()
            .unwrap_or_else(|| start_place(&workbench, cx));
        let shared = Shared::of(cx);
        let (icons, places) = (shared.icons.clone(), shared.places.clone());
        let shared_pictures = shared.pictures.clone();
        let double_click = shared.services.platform.system.double_click_time();
        cx.observe(&icons, |tab, _, cx| tab.icons_arrived(cx))
            .detach();
        let clipboard = Shared::of(cx).clipboard.clone();
        cx.observe(&clipboard, |_, _, cx| cx.emit(TabEvent::Commands)) // Paste goes on and off
            .detach();
        cx.observe(&places, |tab, _, cx| tab.places_changed(cx))
            .detach();
        cx.observe_window_activation(window, |tab, window, cx| {
            if window.is_window_active() {
                tab.activated = Some(cx.background_executor().now());
                if let Some(press) = &mut tab.pointer.press {
                    press.only_activates();
                }
                tab.look_again(cx);
                tab.seek_again();
            }
            cx.notify(); // the selection has another colour
        })
        .detach();
        let tab = cx.weak_entity();
        cx.defer(move |cx| Shared::add_tab(tab, cx));
        let id = cx.entity_id();
        cx.on_release(move |tab, cx| {
            tab.forget_folders(cx);
            let pictures = Shared::of(cx).pictures.clone();
            pictures.update(cx, |pictures, cx| pictures.leave(id, cx));
        })
        .detach();
        cx.observe(&shared_pictures, |tab, _, cx| {
            if tab.active && tab.in_grid {
                cx.notify();
            }
        })
        .detach();
        let kept = request.select.clone().map(Kept::select).unwrap_or_default();
        let (mut history, current) = history_from(request.state.as_ref(), &location)
            .unwrap_or_else(|| (vec![Step::new(location, Kept::default())], 0));
        history[current].kept = kept;
        let mut tab = Self {
            workbench,
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            message_stops: [(); 4].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)),
            notice_stops: [(); 3].map(|()| cx.focus_handle().tab_index(0).tab_stop(true)),
            history,
            current,
            listing: None,
            old: None,
            slow: Slow::No,
            slowly: None,
            shelf: Shelf::default(),
            look_ahead: LookAhead::default(),
            active: false,
            arrivals: 0,
            activated: None,
            page: home::Page::default(),
            typed: TypeAhead::default(),
            pointer: mouse::Pointer::default(),
            columns: header::Columns::new(window, cx),
            icon: IconHandle::new(IconName::Folder),
            shown_icon: None,
            search: None,
            scope: SearchScope::default(),
            results: None,
            sought: None,
            asked_password: None,
            // Until icons are drawn for the first time. They ask for their room themselves.
            list_width: window.viewport_size().width,
            in_grid: false,
            zoomed: 0.,
            scale: window.scale_factor(),
            window: window.window_handle(),
            enters_results: false,
            choices: 0,
            expected: None,
            leaving: None,
            late_delete: None,
            looks_new: None,
            opened_copy: None,
            fetching: None,
            renaming: None,
            second_click: None,
            double_click,
            tip: None,
            right_button: false,
            menu_at: Point::default(),
            behind: None,
            to_mark: None,
        };
        tab.icon = tab.place_icon(cx);
        tab
    }

    /// Where the tab is.
    pub fn place(&self) -> &Location {
        &self.history[self.current].location
    }

    /// Whether what is on the screen is the current place, not the one before.
    pub(crate) fn ready(&self) -> Option<&Listing> {
        let shows = self.results.is_none() || self.shows_results();
        self.listing
            .as_ref()
            .filter(|_| self.old.is_none() && shows)
    }

    pub(crate) fn ready_mut(&mut self) -> Option<&mut Listing> {
        let shows = self.results.is_none() || self.shows_results();
        self.listing
            .as_mut()
            .filter(|_| self.old.is_none() && shows)
    }

    /// The item so many rows below the one with the focus, or above it when negative. From memory, for loading a
    /// preview before it is asked for.
    pub fn neighbour(&self, offset: isize) -> Option<SelectedItem> {
        let listing = self.ready()?;
        let snapshot = &listing.snapshot;
        let mut row = listing.selection.focused_row(snapshot)?;
        // As Quick Look walks: not into groups that are closed.
        for _ in 0..offset.unsigned_abs() {
            row = listing.plan.next_shown(row, offset > 0)?;
        }
        let item = snapshot.row(row)?;
        Some(SelectedItem {
            location: snapshot.location_of(item.slot)?,
            entry: item.to_entry(),
        })
    }

    /// Goes to a place, as a new step of the history. `select` is the item to select there once it is loaded.
    pub fn go(&mut self, location: Location, select: Option<Name>, cx: &mut Context<Self>) {
        if self.behind.is_some() {
            return self.go_in_front(location, select, cx);
        }
        let kept = select.map(Kept::select).unwrap_or_default();
        if location.is_same(self.place()) {
            self.end_search(cx); // something in the folder itself was found
            match (&mut self.listing, kept.focus.is_some()) {
                (Some(listing), true) => {
                    listing.restore = Some(kept);
                    listing.dir.refresh();
                }
                _ => self.refresh(cx),
            }
            return;
        }
        self.leave(cx);
        self.history.truncate(self.current + 1);
        self.history.push(Step::new(location, kept));
        let extra = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..extra);
        self.current = self.history.len() - 1;
        self.arrive(cx);
    }

    /// Goes to a place instead of the current one, which is not what the person was looking for.
    pub(crate) fn go_instead(&mut self, location: Location, select: Name, cx: &mut Context<Self>) {
        self.history[self.current] = Step::new(location, Kept::select(select));
        self.arrive(cx);
    }

    fn go_to_step(&mut self, step: usize, cx: &mut Context<Self>) {
        if step == self.current || step >= self.history.len() {
            return;
        }
        self.leave(cx);
        self.current = step;
        self.arrive(cx);
    }

    /// Goes to what contains this place, with the folder one came out of selected.
    pub(crate) fn go_up(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self.above(cx) {
            let place = self.place();
            // A drive has no name of its own, only its letter: `C:`.
            let drive = || Some(place.local()?.name_or_root());
            let name = place.file_name().or_else(drive);
            self.go(parent, name, cx);
        }
    }

    /// Reads the place again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.group_by_today(cx);
        if let Some(search) = &self.results {
            search.folder.dir.refresh();
            return self.search_again(true, cx);
        }
        if perf::is_on() {
            perf::mark("refresh");
        }
        match &mut self.listing {
            None => {
                let places = Shared::of(cx).places.clone();
                places.update(cx, |places, cx| {
                    places.measure();
                    places.look_outside(cx);
                });
            }
            Some(listing) if matches!(listing.snapshot.state(), LoadState::Failed(_)) => {
                self.try_again(cx);
            }
            Some(listing) => {
                let was_stopped = listing.check == Check::Stopped;
                listing.refresh(cx);
                if was_stopped {
                    self.follow_check(cx);
                }
            }
        }
    }

    /// Whether the rows are what is in the folder now, and not a list from memory. If the person has stopped the look at
    /// the folder, it starts once more.
    pub(crate) fn is_compared(&mut self, cx: &mut Context<Self>) -> bool {
        let check = self.ready().map(|listing| listing.check);
        if check == Some(Check::Stopped) {
            self.refresh(cx);
        }
        !check.is_some_and(Check::is_old)
    }

    /// Reads a place that failed or was stopped from the start.
    pub(crate) fn try_again(&mut self, cx: &mut Context<Self>) {
        if self.results.is_some() {
            return self.search_again(true, cx);
        }
        let places = Shared::of(cx).places.clone();
        places.update(cx, |places, _| places.measure_again());
        self.leave(cx);
        self.arrive(cx);
    }

    /// The disk writes a path that was typed in another way. What is open stays as it is and gets the right name.
    pub(crate) fn respell(&mut self, spelling: &Spelling, cx: &mut Context<Self>) {
        // They are looked for by the name in the history, which is another one from now on.
        let written_wrong = |kept: &Listing| spelling.of(kept.location()).is_some();
        for listing in self.shelf.take_all(written_wrong) {
            listing.discard(cx);
        }
        // The tab and its list never have two names for one place: a new folder is looked for under the name of the tab.
        let mut took_it = true;
        for listing in self.listings() {
            if let Some(spelled) = spelling.of(listing.location()) {
                took_it &= listing.dir.respell(&spelled);
            }
        }
        let mut here = false;
        for (index, step) in self.history.iter_mut().enumerate() {
            if index == self.current && !took_it {
                continue;
            }
            if let Some(spelled) = spelling.of(&step.location) {
                step.location = spelled;
                here |= index == self.current;
            }
        }
        if here {
            cx.emit(TabEvent::Title);
            cx.emit(TabEvent::Location);
        }
    }

    /// File associations changed.
    pub(crate) fn name_types_again(&mut self, cx: &mut Context<Self>) {
        self.forget_folders(cx); // their rows have the old names
        let folder = self.results.iter_mut().map(|search| &mut search.folder);
        for listing in self.listing.iter_mut().chain(folder) {
            listing.name_types(cx);
        }
    }

    /// Remembers how the current place looks.
    fn leave(&mut self, cx: &mut Context<Self>) {
        self.history[self.current].searched = self.search.clone();
        if let Some(search) = self.results.take() {
            // Back leads to the results, and Esc there to the folder as it was before the search.
            self.history[self.current].kept = search.folder.keep();
            self.put_away(search.folder, cx);
            return;
        }
        if self.old.is_some() {
            return; // it was never shown, and what was to be restored stays to be restored
        }
        let step = &mut self.history[self.current];
        match &self.listing {
            Some(listing) => step.kept = listing.keep(),
            None => (step.kept, step.thing) = (Kept::default(), self.page.selected()),
        }
    }

    /// Opens the place the history points to, and tells the window.
    fn arrive(&mut self, cx: &mut Context<Self>) {
        (self.search, self.enters_results) = (None, false);
        self.typed.forget();
        self.hide_tip(cx);
        self.pointer = mouse::Pointer::default();
        (self.expected, self.leaving) = (None, None);
        (self.late_delete, self.looks_new) = (None, None);
        self.opened_copy = None;
        (self.renaming, self.second_click) = (None, None);
        self.sought = None;
        self.page.focus_first();
        self.icon = self.place_icon(cx);
        let location = self.place().clone();
        if !matches!(location, Location::Home | Location::ThisPc) {
            AppState::update(cx, |state| state.visited(&location));
        }
        self.load(cx);
        if let Some(searched) = self.history[self.current].searched.take() {
            self.search = Some(searched);
            self.search_again(false, cx);
        }
        for event in [
            TabEvent::Title,
            TabEvent::Location,
            TabEvent::Selection,
            TabEvent::Status,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    /// Starts reading the current place.
    fn load(&mut self, cx: &mut Context<Self>) {
        if perf::is_on() {
            perf::mark("open folder");
        }
        self.slow = Slow::No;
        self.slowly = None;
        let read_ahead = self.look_ahead.take();
        let previous = self.listing.take();
        if let Some(previous) = previous {
            previous.dir.stop();
            if self.old.is_none() && !previous.snapshot.is_empty() {
                self.old = Some(previous);
            } else {
                self.put_away(previous, cx);
            }
        }
        let location = self.place().clone();
        if matches!(location, Location::Home | Location::ThisPc) {
            self.drop_old(cx);
            let step = &self.history[self.current];
            match &step.kept.focus {
                Some(name) => self.page.select_drive(name.display().as_ref()),
                None => self.page.select(step.thing.clone()),
            }
            self.read_recent(cx);
            let places = Shared::of(cx).places.clone();
            places.update(cx, |places, _| places.measure());
            return;
        }
        let view = match &self.behind {
            Some(_) => in_preview::view(),
            None => folder_view(&location, cx),
        };
        let options = self.options(&view, None, cx);
        let kept = &self.history[self.current].kept;
        let restore = kept.is_something().then(|| kept.clone());
        if let Some(mut listing) = self.take_kept(&location, &view, &options, cx) {
            listing.come_back(restore, self.lines_for(&view, cx), cx);
            self.listing = Some(listing);
            self.drop_old(cx);
            self.follow_check(cx);
            if perf::is_on() {
                perf::mark("folder from memory");
                self.to_mark = Some("folder from memory drawn");
            }
            cx.emit(TabEvent::Commands); // what can be done here is known already
            return;
        }
        let ahead = crate::ahead::take(&location, cx);
        let fits = |opened: &Opened| {
            let failed = matches!(opened.dir.snapshot().state(), LoadState::Failed(_));
            *opened.dir.location() == location && opened.options == options && !failed
        };
        let unwatched = ahead.is_none() && read_ahead.as_ref().is_some_and(fits);
        let ahead = ahead.or(match read_ahead {
            Some(opened) if unwatched => Some(opened),
            Some(opened) => {
                opened.discard(cx);
                None
            }
            None => None,
        });
        let read_already = ahead.is_some();
        let opened = match ahead {
            Some(opened) => {
                if opened.options != options {
                    opened.dir.set_view(options);
                }
                opened
            }
            None => {
                let services = &Shared::of(cx).services;
                let watcher = &*services.platform.watcher;
                Opened::start(&location, options, &services.dirs, watcher)
            }
        };
        let lines = self.lines_for(&view, cx);
        let (mut listing, mut wakes) = Listing::new(opened, view, restore, lines);
        if unwatched {
            listing.check_later();
        }
        let number = listing.number;
        listing.task = Some(cx.spawn(async move |this, cx| {
            while let Some(wakes) = next_wakes(&mut wakes).await {
                let told = this.update(cx, |tab, cx| tab.woken(number, &wakes, cx));
                if told.is_err() {
                    break;
                }
            }
        }));
        self.listing = Some(listing);
        self.slowly = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            let timer = |time| executor.timer(time);
            timer(OLD_LIST).await;
            this.update(cx, |tab, cx| {
                tab.drop_old(cx);
                cx.notify();
            })
            .ok();
            timer(WAITING_BAR - OLD_LIST).await;
            this.update(cx, |tab, cx| tab.is_slow(Slow::Bar, cx)).ok();
            timer(WAITING_TEXT - WAITING_BAR).await;
            this.update(cx, |tab, cx| tab.is_slow(Slow::Text, cx)).ok();
        }));
        if read_already {
            self.woken(number, &[Wake::Snapshot], cx); // the first frame has rows then
        }
    }

    fn is_slow(&mut self, slow: Slow, cx: &mut Context<Self>) {
        self.slow = slow;
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// Follows how long it takes to compare a list from memory with its folder. Its rows stay meanwhile.
    pub(crate) fn follow_check(&mut self, cx: &mut Context<Self>) {
        self.slowly = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(WAITING_BAR).await;
            this.update(cx, |tab, cx| tab.is_slow(Slow::Bar, cx)).ok();
            executor.timer(WAITING_TEXT - WAITING_BAR).await;
            this.update(cx, |tab, cx| tab.is_slow(Slow::Text, cx)).ok();
        }));
    }

    /// Follows how long a search takes, as [`load`](Self::load) does for a folder. Rows from before the last letter that
    /// have the new text too stay longer: until something new is found, or the search is over.
    pub(crate) fn follow_search(&mut self, cx: &mut Context<Self>) {
        self.slow = Slow::No;
        self.slowly = Some(cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(OLD_LIST).await;
            this.update(cx, |tab, cx| {
                if !tab.old_results_fit() {
                    tab.drop_old(cx);
                }
                cx.notify();
            })
            .ok();
            executor.timer(WAITING_BAR - OLD_LIST).await;
            this.update(cx, |tab, cx| tab.is_slow(Slow::Bar, cx)).ok();
            executor.timer(WAITING_TEXT - WAITING_BAR).await;
            this.update(cx, |tab, cx| tab.is_slow(Slow::Text, cx)).ok();
        }));
    }

    /// Nobody waits any more.
    pub(crate) fn not_slow(&mut self) {
        (self.slow, self.slowly) = (Slow::No, None);
    }

    /// Watches the folder again after `stale` was set, if the tab is the current one. Another one does when it is.
    pub(crate) fn watch_again(&mut self, cx: &mut Context<Self>) {
        if self.active
            && let Some(listing) = &mut self.listing
        {
            listing.set_active(true, cx);
        }
    }

    pub(crate) fn drop_old(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.results {
            search.folder_shows = false;
        }
        if let Some(old) = self.old.take() {
            self.put_away(old, cx);
        }
    }

    /// Something arrived from another thread.
    fn woken(&mut self, number: u64, wakes: &[Wake], cx: &mut Context<Self>) {
        // While results are shown, this is about the folder behind them.
        let behind = self.results.as_mut().map(|search| &mut search.folder);
        let listing = behind.or(self.listing.as_mut());
        // What one of the folders that were left still had to say doesn't matter. It is read again on the way back.
        let Some(listing) = listing.filter(|listing| listing.number == number) else {
            return;
        };
        for wake in wakes {
            match wake {
                Wake::Snapshot => {}
                Wake::Missed => {
                    listing.stale = true;
                    listing.stop_watching();
                }
                Wake::Unwatched => listing.is_unwatched(),
            }
        }
        if !wakes.contains(&Wake::Snapshot) {
            return;
        }
        if let Some(search) = &mut self.results {
            search.folder.take_snapshot();
            if search.folder.is_finished() && search.folder.check == Check::Later {
                search.folder.check_now(cx);
            }
            search.folder.name_types(cx);
            return;
        }
        self.arrived(cx);
    }

    /// Takes over what the list has now.
    pub(crate) fn arrived(&mut self, cx: &mut Context<Self>) {
        let Some(listing) = &mut self.listing else {
            return;
        };
        let had_rows = !listing.snapshot.is_empty();
        let (was_finished, had_failed) = (listing.is_finished(), listing.has_failed());
        let was_checked = listing.check.is_old();
        let before = was_checked.then(|| listing.snapshot.clone());
        let moved = listing.take_snapshot();
        if before.is_some_and(|before| !looks_as_in(&before, listing)) {
            self.looks_new = Some(cx.background_executor().now());
        }
        listing.name_types(cx);
        let (finished, empty) = (listing.is_finished(), listing.snapshot.is_empty());
        let failed = listing.has_failed();
        if finished && listing.check == Check::Later {
            listing.check_now(cx); // nobody watched it while it was read ahead
        }
        // A list from memory says nothing about the folder yet, nor about the drive or the server it is on.
        let settled = finished && !listing.check.is_old();
        if perf::is_on() {
            if !had_rows && !empty {
                perf::mark("first rows here");
                self.to_mark = Some("first rows drawn");
            }
            if settled && was_checked {
                perf::mark("folder compared");
                self.to_mark = Some("compared folder drawn");
            }
            if finished && !was_finished {
                perf::mark("folder complete");
                self.to_mark = Some("complete folder drawn");
                log::info!(
                    "{:?}, {} rows",
                    listing.snapshot.timing(),
                    listing.snapshot.len()
                );
            }
        }
        if settled {
            self.slowly = None;
            self.slow = Slow::No;
        }
        if settled {
            let error = match listing.snapshot.state() {
                LoadState::Failed(error) => Some(error.kind()),
                _ => None,
            };
            let is_there = !matches!(error, Some(ErrorKind::NotFound | ErrorKind::Offline));
            let at = listing.location().clone();
            let places = Shared::of(cx).places.clone();
            places.update(cx, |places, cx| {
                places.was_opened(&at, is_there, cx);
                if error == Some(ErrorKind::Other) {
                    places.was_refused(&at, cx);
                }
            });
        }
        if finished || !empty {
            self.drop_old(cx);
        }
        if failed && had_rows {
            self.rows_lost(cx);
        }
        if moved {
            cx.emit(TabEvent::Selection);
        }
        if failed != had_failed || (finished && !was_finished && !moved) {
            cx.emit(TabEvent::Commands); // what can be done here is known now
        }
        self.follow_drive(false, cx);
        self.items_left(cx);
        self.delete_compared(cx);
        self.items_arrived(cx);
        self.select_first_result(cx);
        self.edited_item_left(cx);
        self.arrived_behind(cx);
        // What it asks or proposes is about a place that somebody has gone to.
        if settled && self.behind.is_none() {
            self.seek(cx);
            self.ask_if_locked(cx);
            if empty && !was_finished {
                self.look_at_address(cx);
            }
        }
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// Takes the field of a rename away when its row has gone. It would keep the keyboard, and nobody could see it.
    fn edited_item_left(&mut self, cx: &mut Context<Self>) {
        let (Some(renaming), Some(listing)) = (&self.renaming, &self.listing) else {
            return;
        };
        let slot = renaming.slot;
        if listing.snapshot.item(slot).is_some() {
            return;
        }
        self.in_window(cx, move |tab, window, cx| {
            if tab
                .renaming
                .as_ref()
                .is_some_and(|r| r.slot == slot && !r.is_busy())
            {
                tab.end_rename(window, cx);
            }
        });
    }

    /// Lets go of what was going on in rows that are not there any more.
    fn rows_lost(&mut self, cx: &mut Context<Self>) {
        self.hide_tip(cx);
        self.typed.forget();
        self.pointer = mouse::Pointer::default();
        self.second_click = None;
        if self.renaming.is_some() {
            self.in_window(cx, |tab, window, cx| tab.end_rename(window, cx));
        }
    }

    /// A drive that was pulled out and is back brings the folder on it back. `changed`: Windows has just said something
    /// about the drives.
    fn follow_drive(&mut self, changed: bool, cx: &mut Context<Self>) {
        let Some(listing) = &mut self.listing else {
            return;
        };
        let LoadState::Failed(error) = listing.snapshot.state() else {
            listing.drive_gone = false;
            // The folder behind a letter of `subst` is still there without the letter, so nobody says that it has gone.
            let root = crate::places::drive_of(listing.location()).filter(|_| changed);
            let places = Shared::of(cx).places.read(cx);
            if listing.is_finished() && root.is_some_and(|root| places.is_missing(&root)) {
                self.refresh(cx);
            }
            return;
        };
        let again = matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Offline);
        let places = Shared::of(cx).places.read(cx);
        let read_again = match crate::places::drive_of(listing.location()) {
            Some(root) if places.is_missing(&root) => {
                listing.drive_gone = true;
                false
            }
            // Whatever the error was: that was about the drive that wasn't there. Otherwise another disc, or a card in a
            // reader that is always there.
            Some(_) => std::mem::take(&mut listing.drive_gone) || (again && changed),
            None => false,
        };
        if !read_again {
            return;
        }
        if listing.tally.is_some() {
            self.refresh(cx); // results can't be read again, only searched for
        } else {
            listing.refresh(cx);
        }
    }

    /// The selection, the focus or both were changed by the person.
    pub(crate) fn selection_changed(&mut self, cx: &mut Context<Self>) {
        self.choices += 1;
        self.looks_new = None;
        self.enters_results = false;
        self.opened_copy = None;
        self.hide_tip(cx);
        if let Some(listing) = &mut self.listing {
            listing.fresh = false;
            listing.restore = None;
            listing.header = None;
        }
        if self.behind.is_none() {
            self.look_ahead_soon(cx);
        }
        cx.emit(TabEvent::Selection);
        cx.emit(TabEvent::Status);
        cx.notify();
    }

    /// Changes the selection of the current folder. Nothing happens while the one before is still on the screen.
    pub(crate) fn change_selection(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Selection, &bex_core::dir::Snapshot),
    ) {
        // One that failed has nothing to select, and what was selected in it comes back with it.
        let Some(listing) = self.ready_mut().filter(|listing| !listing.has_failed()) else {
            return;
        };
        change(Rc::make_mut(&mut listing.selection), &listing.snapshot);
        self.selection_changed(cx);
    }

    /// The window came to the front: a folder that nobody watches may have changed, or one on a server that doesn't tell.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        if self.active {
            self.group_by_today(cx);
        }
        if self.active {
            // For all folders of all tabs, so once is enough. Those in the back are read when they come to the front.
            Shared::of(cx).services.platform.watcher.check();
        }
        if let Some(listing) = &self.listing
            && self.active
            && listing.unwatched
            && (matches!(listing.location(), Location::Local(_)) || listing.is_in_archive())
            && listing.is_finished()
        {
            self.refresh(cx);
        }
    }

    fn icons_arrived(&mut self, cx: &mut Context<Self>) {
        let icon = self.icon.source();
        if self.shown_icon.as_ref() != Some(&icon) {
            self.shown_icon = Some(icon);
            cx.emit(TabEvent::Title);
        }
        if self.active {
            cx.notify();
        }
    }

    /// Drives came, went or were measured.
    fn places_changed(&mut self, cx: &mut Context<Self>) {
        let arrivals = Shared::of(cx).places.read(cx).arrivals();
        if self.arrivals != arrivals {
            if self.arrivals == 0 {
                self.view_as_usual(cx);
            }
            self.arrivals = arrivals;
            self.icon = self.place_icon(cx);
            self.follow_drive(true, cx);
            self.forget_loose_drives(cx);
            self.read_recent(cx);
        }
        self.read_new_recent(cx);
        cx.emit(TabEvent::Title);
        cx.emit(TabEvent::Location);
        cx.emit(TabEvent::Status); // Home counts the drives and the pins
        if self.active {
            cx.notify();
        }
    }

    /// A tab may be there before Windows has said which folder is Downloads, and shows it as any other until now.
    fn view_as_usual(&mut self, cx: &mut Context<Self>) {
        if self.behind.is_some() || self.results.is_some() {
            return;
        }
        let Some(listing) = self.listing.as_mut().filter(|now| now.tally.is_none()) else {
            return;
        };
        // What the person has chosen for the folder is this, too.
        let view = folder_view(listing.location(), cx);
        if listing.view != view {
            let options = view_options(&view, self.search.as_deref(), cx);
            listing.view = view;
            listing.dir.set_view(options);
            cx.emit(TabEvent::Commands);
        }
    }

    pub(crate) fn settings_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.results {
            search.folder.rows.clear();
            let options = view_options(&search.folder.view, None, cx);
            search.folder.dir.set_view(options);
            // What is hidden decides which folders are looked into.
            self.search_again(true, cx);
            cx.emit(TabEvent::Commands);
            return;
        }
        if let Some(listing) = &mut self.listing {
            listing.rows.clear();
            if self.behind.is_none() {
                let options = view_options(&listing.view, self.search.as_deref(), cx);
                listing.dir.set_view(options);
            }
        }
        cx.emit(TabEvent::Commands);
        cx.notify();
    }

    fn options(&self, view: &FolderView, search: Option<&str>, cx: &App) -> ViewOptions {
        match &self.behind {
            Some(_) => in_preview::options(),
            None => view_options(view, search, cx),
        }
    }

    /// How the current folder is shown.
    pub fn view(&self) -> FolderView {
        self.listing
            .as_ref()
            .map(|listing| listing.view.clone())
            .unwrap_or_default()
    }

    /// Changes how the current folder is shown, and remembers it for the folder.
    pub fn set_view(&mut self, view: FolderView, cx: &mut Context<Self>) {
        let Some(listing) = &mut self.listing else {
            return;
        };
        if listing.view == view {
            return;
        }
        if listing.view.group != view.group {
            // Other groups, which nobody has closed yet.
            (listing.closed, listing.header) = Default::default();
        }
        if listing.tally.is_some() {
            // The order of results is not the order of the folder.
            listing.view = view;
            let options = view_options(&listing.view, None, cx);
            listing.dir.set_view(options);
            cx.emit(TabEvent::Commands);
            cx.notify();
            return;
        }
        let location = listing.location().clone();
        let services = &Shared::of(cx).services;
        services
            .views
            .update(|views| views.set(&location, Some(view.clone())));
        listing.view = view;
        let options = view_options(&listing.view, self.search.as_deref(), cx);
        listing.dir.set_view(options);
        cx.emit(TabEvent::Commands);
        cx.notify();
    }

    /// A click on a column header: sorts by it, or turns the order around.
    pub fn sort_by(&mut self, by: SortBy, cx: &mut Context<Self>) {
        let mut view = self.view();
        view.sort = if view.sort.by == by {
            view.sort.reversed()
        } else {
            Sort::new(by)
        };
        self.set_view(view, cx);
    }

    /// Opens a place in this tab, or beside it.
    pub(crate) fn open_place(
        &mut self,
        location: Location,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if open_in == OpenIn::Here {
            return self.go(location, None, cx);
        }
        self.workbench
            .update(cx, |workbench, cx| {
                workbench.open_location(location, None, open_in, window, cx);
            })
            .ok();
    }

    /// Stops what is still loading: Esc. Returns whether there was anything to stop.
    pub(crate) fn stop_loading(&mut self, cx: &mut Context<Self>) -> bool {
        // A list from memory is there at once. Only a look at the folder that takes long enough to be seen is something
        // to stop: otherwise an Esc right after Back would leave an old list behind for nothing.
        let seen = self.slow > Slow::No;
        match &mut self.listing {
            Some(listing) if listing.check == Check::Running => {
                if !seen {
                    return false;
                }
                listing.stop();
                self.late_delete = None;
                self.not_slow();
                cx.emit(TabEvent::Status);
                cx.notify();
                true
            }
            Some(listing) if !listing.is_finished() => {
                listing.stop();
                if let Some(search) = &mut self.results {
                    search.stop();
                }
                self.drop_old(cx);
                true
            }
            _ => false,
        }
    }

    /// The places of the crumbs in the address bar.
    fn crumbs(&self, cx: &App) -> Vec<Option<Location>> {
        let crumbs = self.address(cx).map(|address| address.crumbs);
        let crumbs = crumbs.unwrap_or_default().into_iter();
        crumbs.map(|crumb| crumb.location).collect()
    }

    fn place_icon(&self, cx: &mut Context<Self>) -> IconHandle {
        let of = match self.place() {
            Location::Home => return IconHandle::new(IconName::Home),
            Location::ThisPc => return IconHandle::new(IconName::Pc),
            Location::S3 { .. } => return IconHandle::new(IconName::Cloud),
            // The icon of a folder on a server is that server's business. It may not answer.
            Location::Local(path) if path.is_unc() => IconOf::Folder,
            Location::Local(path) => {
                let root = path.root();
                let places = Shared::of(cx).places.read(cx);
                match places.drives().iter().find(|d| d.drive.root.is_same(&root)) {
                    // So is that of a share with a letter. The drive itself looks as in the navigation pane, where a
                    // drive that is not connected is crossed out.
                    Some(drive) if drive.drive.kind == DriveKind::Network => match path.is_root() {
                        true => return drive.icon.clone(),
                        false => IconOf::Folder,
                    },
                    _ => IconOf::Item(path.clone()),
                }
            }
            Location::Archive { file, .. } => {
                let name = file.file_name().unwrap_or_default();
                let extension = String::from_utf8_lossy(name.as_ref().extension()).to_lowercase();
                IconOf::Extension(extension.into())
            }
        };
        let size = (16. * self.scale).round() as u32;
        let icons = Shared::of(cx).icons.clone();
        icons.update(cx, |icons, _| icons.get(of, size))
    }
}

/// What a new tab shows: Home, unless Settings say otherwise.
fn start_place(workbench: &WeakEntity<Workbench>, cx: &App) -> Location {
    match &Shared::of(cx).services.settings.get().new_tab {
        NewTab::Home => Location::Home,
        NewTab::ThisPc => Location::ThisPc,
        NewTab::Folder(place) => place.0.clone(),
        NewTab::SameAsCurrent => workbench
            .upgrade()
            .and_then(|workbench| workbench.read(cx).active_tab()?.location(cx))
            .unwrap_or(Location::Home),
    }
}

/// How a folder was shown last. Downloads is about what is new.
pub(crate) fn folder_view(location: &Location, cx: &App) -> FolderView {
    let shared = Shared::of(cx);
    if let Some(view) = shared.services.views.get().get(location) {
        return view.clone();
    }
    let places = shared.places.read(cx);
    let downloads = places.known(KnownFolder::Downloads);
    let is_downloads =
        downloads.is_some_and(|path| location.is_same(&Location::Local(path.clone())));
    FolderView {
        sort: Sort::new(if is_downloads {
            SortBy::Modified
        } else {
            SortBy::Name
        }),
        group: is_downloads.then_some(SortBy::Modified),
        ..FolderView::default()
    }
}

pub(crate) fn view_options(view: &FolderView, search: Option<&str>, cx: &App) -> ViewOptions {
    let services = &Shared::of(cx).services;
    let format = &*services.platform.format;
    options_for(view, search, &services.settings.get(), format)
}

pub(crate) fn options_for(
    view: &FolderView,
    search: Option<&str>,
    settings: &Settings,
    format: &dyn Format,
) -> ViewOptions {
    let by = match view.group {
        Some(SortBy::Name) => Some(GroupBy::Name),
        Some(SortBy::Modified) => Some(GroupBy::Modified(format.days())),
        Some(SortBy::Type) => Some(GroupBy::Type),
        Some(SortBy::Size) => Some(GroupBy::Size),
        _ => None,
    };
    ViewOptions {
        sort: view.sort,
        group: by.map(|by| Grouping {
            by,
            descending: view.group_descending(),
        }),
        filter: search.unwrap_or_default().to_owned(),
        show_hidden: settings.show_hidden,
        show_protected: settings.show_protected,
    }
}

impl TabItem for FilesTab {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, cx: &App) -> SharedString {
        elsewhere::title(self.place(), cx)
    }

    fn parent_title(&self, cx: &App) -> Option<SharedString> {
        Some(elsewhere::title(&self.above(cx)?, cx))
    }

    fn icon(&self, _: &App) -> IconSource {
        self.icon.source()
    }

    fn description(&self, cx: &App) -> SharedString {
        match self.place() {
            Location::Home | Location::ThisPc => self.title(cx),
            place => format!("Folder, {place}").into(),
        }
    }

    fn location(&self, _: &App) -> Option<Location> {
        Some(self.place().clone())
    }

    fn selection(&self, cx: &App) -> TabSelection {
        match &self.listing {
            None => self.page_selection(cx),
            Some(_) => self
                .ready()
                .map(|listing| TabSelection::from_snapshot(&listing.snapshot, &listing.selection))
                .unwrap_or_default(),
        }
    }

    fn address(&self, cx: &App) -> Option<Address> {
        if let Some(elsewhere) = elsewhere::of(self.place(), cx)
            && let Some(address) = elsewhere.address(self.place(), cx)
        {
            return Some(address);
        }
        let mut address = Address::from_location(self.place());
        let places = Shared::of(cx).places.read(cx);
        for crumb in &mut address.crumbs {
            if let Some(location) = &crumb.location {
                crumb.name = places.title(location);
                crumb.has_menu = *location != Location::Home;
            }
        }
        Some(address)
    }

    fn navigation(&self, cx: &App) -> Navigation {
        if self.behind.is_some() {
            let workbench = self.workbench.upgrade();
            let tab = workbench.and_then(|w| Some(w.read(cx).active_tab()?.navigation(cx)));
            return tab.unwrap_or_default();
        }
        Navigation {
            back: self.current > 0,
            forward: self.current + 1 < self.history.len(),
            up: self.above(cx).is_some(),
            refresh: true,
        }
    }

    fn history(&self, cx: &App) -> History {
        let icon = |location: &Location| match location {
            Location::Home => IconName::Home,
            Location::ThisPc => IconName::Pc,
            Location::S3 { .. } => IconName::Cloud,
            _ => IconName::Folder,
        };
        History {
            entries: self
                .history
                .iter()
                .map(|step| HistoryEntry {
                    name: elsewhere::title(&step.location, cx),
                    icon: icon(&step.location).into(),
                })
                .collect(),
            current: self.current,
        }
    }

    fn navigate(&mut self, to: NavigateTo, _: &mut Window, cx: &mut Context<Self>) {
        match to {
            NavigateTo::Back if self.current > 0 => self.go_to_step(self.current - 1, cx),
            NavigateTo::Back => {}
            NavigateTo::Forward => self.go_to_step(self.current + 1, cx),
            NavigateTo::History(step) => self.go_to_step(step, cx),
            NavigateTo::Up => self.go_up(cx),
            NavigateTo::Refresh => self.refresh(cx),
            NavigateTo::Crumb(crumb) => {
                let crumbs = self.crumbs(cx);
                let Some(target) = crumbs.get(crumb).cloned().flatten() else {
                    return;
                };
                // The folder on the way down is selected, as when going up.
                let below = crumbs.get(crumb + 1).and_then(|c| c.as_ref()?.file_name());
                self.go(target, below, cx);
            }
        }
    }

    fn open_here(&mut self, request: &TabRequest, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let location = request
            .location
            .clone()
            .unwrap_or_else(|| start_place(&self.workbench, cx));
        self.go(location, request.select.clone(), cx);
        true
    }

    fn crumb_menu(
        &mut self,
        crumb: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<MenuEntry>> {
        let crumbs = self.crumbs(cx);
        let Some(folder) = crumbs.get(crumb).cloned().flatten() else {
            return Task::ready(Vec::new());
        };
        let next = crumbs.get(crumb + 1).cloned().flatten();
        commands::folders_menu(folder, next, cx)
    }

    fn command_bar(&self, cx: &App) -> CommandBarLayout {
        let in_s3 = matches!(self.place(), Location::S3 { .. });
        commands::bar(!self.archives(cx).is_empty(), in_s3)
    }

    fn status(&self, cx: &App) -> Vec<StatusText> {
        let drag = self.fetching.as_ref().and_then(Fetching::status);
        let drag = drag.map(|text| StatusText {
            id: "drag".into(),
            text,
        });
        if self.listing.is_none() {
            return self.page_status(cx).into_iter().chain(drag).collect();
        }
        let texts = match self.ready() {
            Some(listing) => {
                let mut texts = messages::status(listing, self.search.is_some(), cx);
                if listing.check == Check::Running && self.slow == Slow::Text {
                    let what = messages::waits_for(listing.location());
                    texts[0] = format!("{}, still waiting for {what}\u{2026}", texts[0]).into();
                }
                texts
            }
            None => Vec::new(),
        };
        let ids = ["count", "selection"];
        let texts = ids.into_iter().zip(texts);
        let copy = self.opened_copy.clone().map(|text| ("copy", text));
        texts
            .chain(copy)
            .map(|(id, text)| StatusText {
                id: id.into(),
                text,
            })
            .chain(drag)
            .collect()
    }

    fn search_hint(&self, cx: &App) -> Option<SharedString> {
        Some(format!("Search {}", self.title(cx)).into())
    }

    fn search_text(&self, _: &App) -> Option<SharedString> {
        self.search.clone()
    }

    fn search(&mut self, query: Option<&str>, _: &mut Window, cx: &mut Context<Self>) {
        self.search_for(query, cx);
    }

    fn search_state(&self, _: &App) -> SearchState {
        self.how_it_goes()
    }

    fn search_step(
        &mut self,
        step: SearchStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(step, SearchStep::Down | SearchStep::Next) {
            self.enter_results(window, cx);
        }
        false // the box hands the keyboard over
    }

    fn set_search_scope(&mut self, scope: SearchScope, _: &mut Window, cx: &mut Context<Self>) {
        self.scope = scope;
        self.search_again(false, cx);
    }

    fn save_state(&self, _: &App) -> Option<Value> {
        Some(saved_history(&self.history, self.current))
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if let Some(search) = &mut self.results {
            search.folder.set_active(active, cx);
        }
        match &mut self.listing {
            Some(listing) => listing.set_active(active, cx),
            None if active => self.load(cx),
            None => {}
        }
        if active {
            self.group_by_today(cx);
            self.seek_again();
            cx.notify();
        } else {
            self.drop_old(cx);
            self.leave_grid(cx);
            self.hide_tip(cx);
            self.pointer = mouse::Pointer::default();
            self.stop_fetching(cx);
            self.drop_look_ahead(cx);
        }
    }

    fn keep_focus_in_view(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.keep_focused_in_view(cx);
    }
}

impl Render for FilesTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = window.scale_factor();
        if self.scale != scale {
            self.scale = scale;
            self.icon = self.place_icon(cx);
            Shared::fetch_new_icons(scale, cx);
            if let Some(listing) = &mut self.listing {
                listing.rows.clear();
            }
        }
        if let Some(mark) = self.to_mark.take() {
            window.on_next_frame(move |_, _| perf::mark(mark));
        }
        let content = match self.old.as_ref().or(self.listing.as_ref()) {
            Some(_) => self.render_folder(window, cx).into_any_element(),
            None => {
                self.leave_grid(cx);
                home::render(self, window, cx).into_any_element()
            }
        };
        div()
            .size_full()
            .child(content)
            .children(self.follow_fetching(cx))
    }
}

/// The name and kind of an item, for tests and the commands.
pub(crate) fn is_archive_file(name: &Name, kind: Kind) -> bool {
    kind == Kind::File && name.as_ref().is_archive()
}
