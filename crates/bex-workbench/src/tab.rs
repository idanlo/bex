//! What a tab is to the window: [`TabItem`], the plain data it hands over, and the registry entry of its kind.

use std::rc::Rc;

use anyhow::Result;
use bex_core::{
    Entry, Location, Name,
    dir::{Selection, Snapshot},
};
use bex_ui::IconSource;
use gpui::{
    AnyView, App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable, Render,
    SharedString, Subscription, Task, WeakEntity, Window,
};
use serde_json::Value;

use crate::{CommandBarLayout, MenuEntry, Workbench, registry::Registry};

/// A view that can live in a tab.
///
/// The window draws everything around the view: the tab itself, the address, the command bar, the highlighted place in
/// the navigation pane and the status text. It asks the tab for all of that through this trait and never knows what
/// kind of tab it has.
///
/// # A place and a selection
///
/// Two answers are for everybody else. [`TabItem::location`] says where the tab is, as a [`Location`] of `bex-core`, and
/// [`TabItem::selection`] what is selected there. The preview pane, Quick Look, the status bar, "New terminal here" and
/// the address bar work with any kind of tab through these two, without knowing the crate it comes from. A tab that is
/// nowhere, such as Settings, keeps the defaults.
///
/// From the location the window works out the address, the parent's name, the highlighted row of the navigation pane and
/// what to save for the next start. Override those only where the tab knows better: a folder tab says "Local Disk (C:)"
/// where the location alone says "C:".
///
/// # When the window asks
///
/// The answers are read while drawing, so they must come from memory at once: no files, no COM, no waiting. When an
/// answer changes, emit the [`TabEvent`] that says which one. The window then asks again and redraws only the parts
/// that show it. Forgetting the event shows as a bar that is out of date until something else redraws it.
///
/// # Loading
///
/// Creating a tab does not load it. After a restart ten tabs are created and only one is looked at, so start reading in
/// [`TabItem::set_active`] when it first says `true`.
///
/// # Calling the window
///
/// A tab may call [`Workbench`]'s methods from its own event handlers. They only take notes and do the rest after the
/// handler is done, so there is no borrow conflict.
pub trait TabItem: Render + Focusable + EventEmitter<TabEvent> + Sized + 'static {
    /// The id its [`TabKind`] is registered under.
    fn kind(&self) -> &'static str;

    /// The text on the tab: a folder's name, "Storage (C:)", what a terminal's program sets.
    fn title(&self, cx: &App) -> SharedString;

    /// The name of what contains it. Two tabs with the same title show it: "logs (site-a)", "logs (site-b)".
    fn parent_title(&self, cx: &App) -> Option<SharedString> {
        Some(self.location(cx)?.parent()?.title().into())
    }

    /// The icon on the tab and before the address.
    fn icon(&self, cx: &App) -> IconSource;

    /// The tab's tooltip: the full path where there is one.
    fn full_title(&self, cx: &App) -> SharedString {
        self.location(cx)
            .map_or_else(|| self.title(cx), |location| location.to_string().into())
    }

    /// What a screen reader says after the title: kind and full path, "Folder, C:\\Users\\sam\\Downloads".
    fn description(&self, cx: &App) -> SharedString {
        self.full_title(cx)
    }

    /// Where the tab is: the folder it lists, the folder its terminal is in, the drive its map is of.
    ///
    /// Emit [`TabEvent::Location`] when it changes.
    fn location(&self, _cx: &App) -> Option<Location> {
        None
    }

    /// What is selected in it. Cheap: keep what it is made from ready, and read [`TabSelection`] for how.
    ///
    /// Emit [`TabEvent::Selection`] when it changes, also when only the focused item does.
    fn selection(&self, _cx: &App) -> TabSelection {
        TabSelection::default()
    }

    /// What the address area shows. Worked out from the location. `None` leaves it empty, for a tab without a place.
    fn address(&self, cx: &App) -> Option<Address> {
        self.location(cx)
            .map(|location| Address::from_location(&location))
    }

    /// Which ways out of the current place exist.
    fn navigation(&self, _cx: &App) -> Navigation {
        Navigation::default()
    }

    /// The places the tab was at, for the list that a long press on Back or Forward opens. Asked for when it opens.
    fn history(&self, _cx: &App) -> History {
        History::default()
    }

    /// Goes somewhere. Only called for what [`TabItem::navigation`], [`TabItem::address`] and [`TabItem::history`]
    /// offered.
    fn navigate(&mut self, _to: NavigateTo, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Shows what `request` describes in this tab, as another step of its history, instead of opening a new tab for it.
    ///
    /// The request is of this tab's kind, and it holds what the kind's factory would get. Select
    /// [`TabRequest::select`] once it is loaded. Return `false` when the tab cannot do it; a new tab is opened then.
    fn open_here(
        &mut self,
        _request: &TabRequest,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    /// The menu of a breadcrumb's chevron: the folders inside that crumb, with the one on the path checked.
    ///
    /// It is a task because it reads a folder. The menu opens when the task is done; resolve to nothing to open none.
    fn crumb_menu(
        &mut self,
        _crumb: usize,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Vec<MenuEntry>> {
        Task::ready(Vec::new())
    }

    /// What the command bar holds for this tab. Commands that do not apply now stay in it and are greyed out by their
    /// own `enabled` function. An empty layout hides the bar.
    fn command_bar(&self, _cx: &App) -> CommandBarLayout {
        CommandBarLayout::default()
    }

    /// Why a command that would be possible with what is selected isn't in this tab: "Windows uses this file." The person
    /// reads it in the tooltip of the button and in the menu.
    ///
    /// For a tab that knows more about its items than the crate the command comes from. It is asked about commands that
    /// have an [`enabled`](crate::Command::enabled) function, after that one said yes, and while drawing. Emit
    /// [`TabEvent::Commands`] when the answer changes, unless the selection does too.
    fn refusal(&self, _command: &str, _cx: &App) -> Option<SharedString> {
        None
    }

    /// The texts at the left of the status bar.
    fn status(&self, _cx: &App) -> Vec<StatusText> {
        Vec::new()
    }

    /// The places the tab is at, for the navigation pane: the current one first, then what contains it, outwards.
    ///
    /// The pane highlights the item with the first of these keys that it shows. Worked out from the location with
    /// [`nav_key`]; only a tab without a location has to think of its own.
    fn nav_keys(&self, cx: &App) -> Vec<SharedString> {
        std::iter::successors(self.location(cx), Location::parent)
            .map(|location| nav_key(&location))
            .collect()
    }

    /// The tab is a page of its own, such as Settings: the navigation pane and the preview pane make way for it. It draws
    /// down to the left edge of the window, and on the chrome's colour.
    fn fills_window(&self) -> bool {
        false
    }

    /// The preview pane has a place beside the tab when it is switched on. A tab without files to look at, such as a
    /// terminal, or that needs the width more, such as Storage, returns `false`. The pane then makes way as it does in a
    /// narrow window: the setting stays as it is, and Alt+P opens Quick Look.
    fn has_preview_pane(&self) -> bool {
        true
    }

    /// The search box's hint: "Search Downloads". `None` greys the box out.
    fn search_hint(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// What is being searched for, when the tab shows results. The box shows it again when the tab comes to the front.
    ///
    /// Emit [`TabEvent::Location`] when the tab changes it by itself, for example when it goes to another folder.
    fn search_text(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// Searches. Called after every letter with what is in the box, and with `None` when the search is over: show the
    /// place again, with the selection it had.
    ///
    /// Down and Enter in the box put the keyboard into the tab, where the first result should be focused, unless
    /// [`TabItem::search_step`] says otherwise.
    fn search(&mut self, _query: Option<&str>, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// How the search goes, and what the box offers besides the text. The box asks for it again after
    /// [`TabEvent::Search`]. The default offers nothing.
    fn search_state(&self, _cx: &App) -> SearchState {
        SearchState::default()
    }

    /// The person chose where to search, out of [`SearchState::scopes`]. Search again if something is searched for, and
    /// emit [`TabEvent::Search`].
    fn set_search_scope(
        &mut self,
        _scope: SearchScope,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    /// A key in the search box that leads to a result. For a tab that marks what it finds in place, as a terminal does:
    /// go to the next match and return `true`. The keyboard then stays in the box, and only Esc leaves it.
    ///
    /// The default returns `false`: Enter and Down go to the results, and the other keys do nothing.
    fn search_step(
        &mut self,
        _step: SearchStep,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    /// Asked before the tab closes. A terminal that is running something wants to be asked about.
    ///
    /// It can be asked more than once, and the tab can stay in the end, so do no more here than answer.
    fn before_close(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> CloseDecision {
        CloseDecision::Close
    }

    /// What to remember besides the location, so that the tab can be opened again: after a restart, by "Reopen closed
    /// tab", in another window. The tab kind's factory gets both back, as [`TabRequest::location`] and
    /// [`TabRequest::state`].
    ///
    /// [`Value::Null`], which is the default for a tab with a location, means that the location is enough. `None` means
    /// that the tab cannot be brought back.
    fn save_state(&self, cx: &App) -> Option<Value> {
        self.location(cx).map(|_| Value::Null)
    }

    /// The tab was brought to the front, or another one was. A tab in the background stops watching and drawing.
    fn set_active(&mut self, _active: bool, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// The tab loses room at its lower edge with the next frame, and nobody asked for it. If the focused item can be seen
    /// now, scroll so that it still can.
    fn keep_focus_in_view(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}
}

/// Something the window shows about a tab has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabEvent {
    /// Title, parent title or icon.
    Title,
    /// Location, address, history, search or navigation keys. Emit [`TabEvent::Title`] too when that changed.
    Location,
    /// What is selected, or which item is focused. Everything that depends on it is asked again, the command bar too.
    Selection,
    /// The command bar, or whether one of its commands is enabled, when the selection is still the same.
    Commands,
    /// The status text.
    Status,
    /// [`TabItem::search_state`]. Emit [`TabEvent::Status`] too, when the count is in the status bar.
    Search,
    /// The tab wants to be closed: its program ended. It is not asked again.
    CloseRequested,
}

/// Where a tab searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SearchScope {
    /// The folder and everything below it.
    #[default]
    Subfolders,
    /// Only what is in the folder itself.
    ThisFolder,
    /// Every drive of this PC.
    ThisPc,
}

impl SearchScope {
    /// "This folder and subfolders".
    pub fn name(self) -> &'static str {
        match self {
            Self::Subfolders => "This folder and subfolders",
            Self::ThisFolder => "This folder only",
            Self::ThisPc => "This PC",
        }
    }
}

/// How the search of a tab goes. See [`TabItem::search_state`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchState {
    /// Where the person can choose to search, for the chevron in the box. Empty: there is nothing to choose.
    pub scopes: Vec<SearchScope>,
    /// The one of them that is chosen.
    pub scope: SearchScope,
    /// How many were found so far. `None` while nothing is searched for.
    pub found: Option<usize>,
    /// More may still be found.
    pub running: bool,
    /// Something short inside the box, for a tab whose results are not a list: "No matches", "3 of 12".
    pub note: Option<SharedString>,
}

impl SearchState {
    /// What the status bar says instead of the number of items: "214 results, searching\u{2026}". For
    /// [`TabItem::status`].
    pub fn status(&self) -> Option<StatusText> {
        let found = self.found?;
        let results = if found == 1 { "result" } else { "results" };
        let count = with_commas(found);
        let text = if self.running {
            format!("{count} {results}, searching\u{2026}")
        } else {
            format!("{count} {results}")
        };
        Some(StatusText {
            id: "count".into(),
            text: text.into(),
        })
    }
}

/// 12482 as "12,482".
fn with_commas(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// A key in the search box, for [`TabItem::search_step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchStep {
    /// Enter or F3.
    Next,
    /// Shift+Enter or Shift+F3.
    Previous,
    /// The Up arrow.
    Up,
    /// The Down arrow.
    Down,
}

/// How a place is called in the navigation pane: the same for every way of writing a path.
///
/// [`TabItem::nav_keys`] and [`crate::NavNode::location`] use it. Rows for something that is not a [`Location`] take
/// any other text.
pub fn nav_key(location: &Location) -> SharedString {
    location.folder_key().into()
}

/// One item that is selected or focused in a tab.
#[derive(Clone, Debug)]
pub struct SelectedItem {
    /// Where it is.
    pub location: Location,
    /// Its name, kind, size and dates, as they were when the list was read.
    pub entry: Entry,
}

/// What is selected in a tab.
///
/// The window and the preview ask for this after every arrow key, also with a hundred thousand items selected. So it
/// holds the focused item and the count, and makes the list of all items only when [`TabSelection::items`] is called.
/// Call that when the person does something with them, and not while drawing.
#[derive(Clone, Default)]
pub struct TabSelection {
    /// The item the keyboard is on. It is not always selected: see [`TabSelection::single`].
    pub focused: Option<SelectedItem>,
    /// Whether that item is one of the selected ones.
    pub focused_is_selected: bool,
    /// How many are selected.
    pub count: usize,
    /// What a person has to be told before all of it is deleted, because the tab doesn't show it: "The filter hides 12 of
    /// the 13 files in this folder." Whoever deletes puts it into the question, and asks also where it wouldn't without.
    pub warning: Option<SharedString>,
    items: Option<Rc<dyn Fn() -> Vec<SelectedItem>>>,
}

impl TabSelection {
    /// For a tab that knows its items another way than through `bex_core::dir`. `items` makes the list of the selected
    /// ones, in the order of the screen.
    pub fn new(
        focused: Option<SelectedItem>,
        focused_is_selected: bool,
        count: usize,
        items: impl Fn() -> Vec<SelectedItem> + 'static,
    ) -> Self {
        Self {
            focused,
            focused_is_selected,
            count,
            warning: None,
            items: Some(Rc::new(items)),
        }
    }

    /// Adds what a question before a deletion has to say. See [`TabSelection::warning`].
    pub fn with_warning(mut self, warning: Option<SharedString>) -> Self {
        self.warning = warning;
        self
    }

    /// For a tab that shows an open folder of `bex_core::dir`. It keeps both handles and copies no item but the focused
    /// one.
    pub fn from_snapshot(snapshot: &std::sync::Arc<Snapshot>, selection: &Rc<Selection>) -> Self {
        let focus = selection.focus();
        let (snapshot, selection) = (snapshot.clone(), selection.clone());
        Self {
            focused: focus.and_then(|slot| {
                Some(SelectedItem {
                    location: snapshot.location_of(slot)?,
                    entry: snapshot.item(slot)?.to_entry(),
                })
            }),
            focused_is_selected: focus.is_some_and(|slot| selection.contains(slot)),
            count: selection.len(),
            warning: None,
            items: Some(Rc::new(move || {
                selection
                    .selected_rows(&snapshot)
                    .filter_map(|item| {
                        Some(SelectedItem {
                            location: snapshot.location_of(item.slot)?,
                            entry: item.to_entry(),
                        })
                    })
                    .collect()
            })),
        }
    }

    /// Whether nothing is selected.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Every selected item, from the top of the list. This makes the list: once for one thing the person does.
    pub fn items(&self) -> Vec<SelectedItem> {
        self.items.as_ref().map(|items| items()).unwrap_or_default()
    }

    /// The selected item, when it is exactly one: what the preview shows.
    pub fn single(&self) -> Option<SelectedItem> {
        if self.count != 1 {
            return None;
        }
        if self.focused_is_selected {
            return self.focused.clone();
        }
        self.items().pop()
    }
}

/// The place a tab is at, in the form the address area shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// The folders from the outermost to the current one.
    pub crumbs: Vec<Crumb>,
    /// The same as text, for editing and copying.
    pub text: SharedString,
}

impl Address {
    /// The address of a place, with names taken from the place itself. Every crumb has a menu.
    pub fn from_location(location: &Location) -> Self {
        Self {
            crumbs: location
                .breadcrumbs()
                .into_iter()
                .map(|crumb| Crumb {
                    name: crumb.label.into(),
                    has_menu: true,
                    location: Some(crumb.location),
                })
                .collect(),
            text: location.to_string().into(),
        }
    }
}

/// One folder of an [`Address`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    /// The folder's name.
    pub name: SharedString,
    /// Whether the chevron after it opens a menu of the folders inside. Off for places without any.
    pub has_menu: bool,
    /// Where it is. With it, Ctrl and a click or the middle button open the crumb in a tab of its own.
    pub location: Option<Location>,
}

/// Which of the navigation buttons work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Navigation {
    /// There is something to go back to.
    pub back: bool,
    /// There is something to go forward to.
    pub forward: bool,
    /// The place is inside another one.
    pub up: bool,
    /// The place can be read again.
    pub refresh: bool,
}

/// Where a tab was.
#[derive(Clone, Default)]
pub struct History {
    /// Every place from the first to the last, the current one included.
    pub entries: Vec<HistoryEntry>,
    /// Which of them the tab is at.
    pub current: usize,
}

/// One place of a [`History`].
#[derive(Clone)]
pub struct HistoryEntry {
    /// Its name.
    pub name: SharedString,
    /// Its icon.
    pub icon: IconSource,
}

/// Where [`TabItem::navigate`] should go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigateTo {
    /// One step back in the history.
    Back,
    /// One step forward in the history.
    Forward,
    /// A place of [`History::entries`]. The steps after it stay, as with [`NavigateTo::Back`].
    History(usize),
    /// What contains the current place.
    Up,
    /// The same place, read again.
    Refresh,
    /// A crumb of the address, its index in [`Address::crumbs`].
    Crumb(usize),
}

/// One text at the left of the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusText {
    /// The part after `status.` in the automation id: `count`, `selection`.
    pub id: SharedString,
    /// "26 items".
    pub text: SharedString,
}

/// The answer to "may I close you?".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    /// Yes.
    Close,
    /// Ask the person first.
    Ask {
        /// "Close this tab?"
        title: SharedString,
        /// "“robocopy” is still running."
        message: SharedString,
        /// The button that closes it: "Close tab".
        confirm: SharedString,
    },
    /// The same, with a third way: it closes by itself when what runs is over.
    AskOrWait {
        /// "2 operations are still running."
        title: SharedString,
        /// What closing now means for them.
        message: SharedString,
        /// The main button: "Finish, then close". For now everything stays open.
        wait: SharedString,
        /// Called after that button. Whoever asks also closes it when the time has come, with
        /// [`Workbench::close_window`](crate::Workbench::close_window).
        on_wait: OnWait,
        /// The button that closes it now: "Cancel them and close".
        confirm: SharedString,
        /// The button that changes nothing: "Keep Bex open".
        stay: SharedString,
    },
}

/// What [`CloseDecision::AskOrWait`] calls when the person would rather wait.
#[derive(Clone, Copy, Debug)]
pub struct OnWait(pub fn(&mut Window, &mut App));

/// The compiler may give one function two addresses, so two that do the same can count as different. Nobody decides
/// anything by it: answers are compared with [`CloseDecision::Close`].
impl PartialEq for OnWait {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

impl Eq for OnWait {}

/// A tab that should exist: a kind, a place, and what the kind's factory needs besides.
///
/// It is what session restore, "Reopen closed tab" and "New window" pass around, and it can be saved as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct TabRequest {
    /// The id of a registered [`TabKind`].
    pub kind: SharedString,
    /// Where the tab should be. `None` opens the kind's start.
    pub location: Option<Location>,
    /// The item to select there. It is not saved.
    pub select: Option<Name>,
    /// What [`TabItem::save_state`] returned, or what the kind documents.
    pub state: Option<Value>,
}

impl TabRequest {
    /// The start of a kind.
    pub fn new(kind: impl Into<SharedString>) -> Self {
        Self {
            kind: kind.into(),
            location: None,
            select: None,
            state: None,
        }
    }

    /// A kind with a state.
    pub fn with_state(kind: impl Into<SharedString>, state: Value) -> Self {
        Self::new(kind).state(state)
    }

    /// The tab that shows a place: of the kind that serves it, see [`TabKind::serves`]. `None` when there is none.
    ///
    /// [`Workbench::open_location`] is this and [`Workbench::open`] in one.
    pub fn for_location(location: &Location, cx: &App) -> Option<Self> {
        let kind = Registry::get(cx)
            .tab_kinds
            .iter()
            .find(|kind| (kind.serves)(location))?;
        Some(Self::new(kind.id).location(location.clone()))
    }

    /// Sets the place.
    pub fn location(mut self, location: Location) -> Self {
        self.location = Some(location);
        self
    }

    /// Sets the item to select.
    pub fn select(mut self, name: Option<Name>) -> Self {
        self.select = name;
        self
    }

    /// Sets the state. [`Value::Null`] is none.
    pub fn state(mut self, state: Value) -> Self {
        self.state = (!state.is_null()).then_some(state);
        self
    }
}

/// An entry of the menu beside "New tab".
#[derive(Clone)]
pub struct NewTabEntry {
    /// The part after `menu.` in the automation id: `new-powershell`.
    pub id: SharedString,
    /// "PowerShell".
    pub name: SharedString,
    /// Its icon.
    pub icon: IconSource,
    /// What it opens.
    pub request: TabRequest,
}

type CreateTab = Rc<
    dyn Fn(&TabRequest, WeakEntity<Workbench>, &mut Window, &mut App) -> Result<Box<dyn TabHandle>>,
>;

pub(crate) type ListEntries = Rc<dyn Fn(&App) -> Vec<NewTabEntry>>;

/// A kind of tab. Register it with [`crate::register_tab_kind`].
#[derive(Clone)]
pub struct TabKind {
    /// "files", "terminal". It is saved in the session, so never rename it.
    pub id: &'static str,
    /// Where its entries go in the new-tab menu, and which kind gets a place that several serve. Lower is first: Files 0,
    /// Terminal 100, Storage 200, S3 300.
    pub order: i32,
    /// Makes a tab.
    pub(crate) create: CreateTab,
    /// Which places its tabs can show.
    pub(crate) serves: Rc<dyn Fn(&Location) -> bool>,
    /// Its entries in the new-tab menu, asked for each time the menu opens.
    pub(crate) entries: Option<ListEntries>,
    /// A window has one tab of it at most.
    pub(crate) single: bool,
}

impl TabKind {
    /// A kind whose tabs are made by `create`.
    ///
    /// `create` runs on the main thread while the strip waits for it: build the entity and return. Reading belongs in
    /// [`TabItem::set_active`]. It is called while no entity is borrowed, so it can read the workbench it is given.
    pub fn new<T: TabItem>(
        id: &'static str,
        order: i32,
        create: impl Fn(&TabRequest, WeakEntity<Workbench>, &mut Window, &mut App) -> Result<Entity<T>>
        + 'static,
    ) -> Self {
        Self {
            id,
            order,
            create: Rc::new(move |request, workbench, window, cx| {
                Ok(Box::new(create(request, workbench, window, cx)?))
            }),
            serves: Rc::new(|_| false),
            entries: None,
            single: false,
        }
    }

    /// Says which places a tab of this kind can show. [`Workbench::open_location`] then opens them in one.
    ///
    /// When several kinds serve a place, the one with the lowest `order` gets it. A breadcrumb opened with the middle
    /// button stays in the kind of its tab, if that serves it.
    pub fn serves(mut self, serves: impl Fn(&Location) -> bool + 'static) -> Self {
        self.serves = Rc::new(serves);
        self
    }

    /// Adds entries to the new-tab menu, at this kind's `order`. For entries that belong to no kind of their own, such as
    /// saved S3 locations, there is [`crate::register_new_tab_entries`].
    pub fn entries(mut self, entries: impl Fn(&App) -> Vec<NewTabEntry> + 'static) -> Self {
        self.entries = Some(Rc::new(entries));
        self
    }

    /// Keeps a window at one tab of this kind: opening another brings the one that is there to the front.
    pub fn single(mut self) -> Self {
        self.single = true;
        self
    }
}

type TabEventHandler = Box<dyn Fn(TabEvent, &mut Window, &mut App)>;

/// [`TabItem`] without its type, so that tabs of all kinds fit in one list. Every `Entity` of a tab item is one.
///
/// To get at the real type, for example in a command's `enabled` function, use
/// `handle.view().downcast::<FilesTab>()`.
#[allow(
    missing_docs,
    reason = "each method is the TabItem method of the same name"
)]
pub trait TabHandle: 'static {
    /// The entity's id: stable for the life of the tab.
    fn entity_id(&self) -> EntityId;
    /// The view to draw.
    fn view(&self) -> AnyView;
    /// Another handle to the same tab.
    fn boxed_clone(&self) -> Box<dyn TabHandle>;
    /// Calls `handler` for each event, until the subscription is dropped.
    fn subscribe(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: TabEventHandler,
    ) -> Subscription;
    fn focus_handle(&self, cx: &App) -> FocusHandle;
    fn kind(&self, cx: &App) -> &'static str;
    fn title(&self, cx: &App) -> SharedString;
    fn parent_title(&self, cx: &App) -> Option<SharedString>;
    fn icon(&self, cx: &App) -> IconSource;
    fn full_title(&self, cx: &App) -> SharedString;
    fn description(&self, cx: &App) -> SharedString;
    fn location(&self, cx: &App) -> Option<Location>;
    fn selection(&self, cx: &App) -> TabSelection;
    fn address(&self, cx: &App) -> Option<Address>;
    fn navigation(&self, cx: &App) -> Navigation;
    fn history(&self, cx: &App) -> History;
    fn navigate(&self, to: NavigateTo, window: &mut Window, cx: &mut App);
    fn open_here(&self, request: &TabRequest, window: &mut Window, cx: &mut App) -> bool;
    fn crumb_menu(&self, crumb: usize, window: &mut Window, cx: &mut App) -> Task<Vec<MenuEntry>>;
    fn command_bar(&self, cx: &App) -> CommandBarLayout;
    fn refusal(&self, command: &str, cx: &App) -> Option<SharedString>;
    fn status(&self, cx: &App) -> Vec<StatusText>;
    fn nav_keys(&self, cx: &App) -> Vec<SharedString>;
    fn fills_window(&self, cx: &App) -> bool;
    fn has_preview_pane(&self, cx: &App) -> bool;
    fn search_hint(&self, cx: &App) -> Option<SharedString>;
    fn search_text(&self, cx: &App) -> Option<SharedString>;
    fn search(&self, query: Option<&str>, window: &mut Window, cx: &mut App);
    fn search_state(&self, cx: &App) -> SearchState;
    fn set_search_scope(&self, scope: SearchScope, window: &mut Window, cx: &mut App);
    fn search_step(&self, step: SearchStep, window: &mut Window, cx: &mut App) -> bool;
    fn before_close(&self, window: &mut Window, cx: &mut App) -> CloseDecision;
    fn save_state(&self, cx: &App) -> Option<Value>;
    fn set_active(&self, active: bool, window: &mut Window, cx: &mut App);
    fn keep_focus_in_view(&self, window: &mut Window, cx: &mut App);
}

impl dyn TabHandle {
    /// The tab as something that can be opened again. `None` when it cannot be.
    pub fn to_request(&self, cx: &App) -> Option<TabRequest> {
        let state = self.save_state(cx)?;
        let mut request = TabRequest::new(self.kind(cx)).state(state);
        request.location = self.location(cx);
        Some(request)
    }

    /// Whether the preview pane has a place beside the tab.
    pub(crate) fn leaves_preview(&self, cx: &App) -> bool {
        self.has_preview_pane(cx) && !self.fills_window(cx)
    }
}

impl<T: TabItem> TabHandle for Entity<T> {
    fn entity_id(&self) -> EntityId {
        Entity::entity_id(self)
    }

    fn view(&self) -> AnyView {
        self.clone().into()
    }

    fn boxed_clone(&self) -> Box<dyn TabHandle> {
        Box::new(self.clone())
    }

    fn subscribe(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: TabEventHandler,
    ) -> Subscription {
        window.subscribe(self, cx, move |_, event: &TabEvent, window, cx| {
            handler(*event, window, cx);
        })
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.read(cx).focus_handle(cx)
    }

    fn kind(&self, cx: &App) -> &'static str {
        self.read(cx).kind()
    }

    fn title(&self, cx: &App) -> SharedString {
        self.read(cx).title(cx)
    }

    fn parent_title(&self, cx: &App) -> Option<SharedString> {
        self.read(cx).parent_title(cx)
    }

    fn icon(&self, cx: &App) -> IconSource {
        self.read(cx).icon(cx)
    }

    fn full_title(&self, cx: &App) -> SharedString {
        self.read(cx).full_title(cx)
    }

    fn description(&self, cx: &App) -> SharedString {
        self.read(cx).description(cx)
    }

    fn location(&self, cx: &App) -> Option<Location> {
        self.read(cx).location(cx)
    }

    fn selection(&self, cx: &App) -> TabSelection {
        self.read(cx).selection(cx)
    }

    fn address(&self, cx: &App) -> Option<Address> {
        self.read(cx).address(cx)
    }

    fn navigation(&self, cx: &App) -> Navigation {
        self.read(cx).navigation(cx)
    }

    fn history(&self, cx: &App) -> History {
        self.read(cx).history(cx)
    }

    fn navigate(&self, to: NavigateTo, window: &mut Window, cx: &mut App) {
        self.update(cx, |tab, cx| tab.navigate(to, window, cx));
    }

    fn open_here(&self, request: &TabRequest, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |tab, cx| tab.open_here(request, window, cx))
    }

    fn crumb_menu(&self, crumb: usize, window: &mut Window, cx: &mut App) -> Task<Vec<MenuEntry>> {
        self.update(cx, |tab, cx| tab.crumb_menu(crumb, window, cx))
    }

    fn command_bar(&self, cx: &App) -> CommandBarLayout {
        self.read(cx).command_bar(cx)
    }

    fn refusal(&self, command: &str, cx: &App) -> Option<SharedString> {
        self.read(cx).refusal(command, cx)
    }

    fn status(&self, cx: &App) -> Vec<StatusText> {
        self.read(cx).status(cx)
    }

    fn nav_keys(&self, cx: &App) -> Vec<SharedString> {
        self.read(cx).nav_keys(cx)
    }

    fn fills_window(&self, cx: &App) -> bool {
        self.read(cx).fills_window()
    }

    fn has_preview_pane(&self, cx: &App) -> bool {
        self.read(cx).has_preview_pane()
    }

    fn search_hint(&self, cx: &App) -> Option<SharedString> {
        self.read(cx).search_hint(cx)
    }

    fn search_text(&self, cx: &App) -> Option<SharedString> {
        self.read(cx).search_text(cx)
    }

    fn search(&self, query: Option<&str>, window: &mut Window, cx: &mut App) {
        self.update(cx, |tab, cx| tab.search(query, window, cx));
    }

    fn search_state(&self, cx: &App) -> SearchState {
        self.read(cx).search_state(cx)
    }

    fn set_search_scope(&self, scope: SearchScope, window: &mut Window, cx: &mut App) {
        self.update(cx, |tab, cx| tab.set_search_scope(scope, window, cx));
    }

    fn search_step(&self, step: SearchStep, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |tab, cx| tab.search_step(step, window, cx))
    }

    fn before_close(&self, window: &mut Window, cx: &mut App) -> CloseDecision {
        self.update(cx, |tab, cx| tab.before_close(window, cx))
    }

    fn save_state(&self, cx: &App) -> Option<Value> {
        self.read(cx).save_state(cx)
    }

    fn set_active(&self, active: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |tab, cx| tab.set_active(active, window, cx));
    }

    fn keep_focus_in_view(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |tab, cx| tab.keep_focus_in_view(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use bex_core::Kind;

    use super::*;

    fn place(text: &str) -> Location {
        Location::parse(text).expect("a place")
    }

    fn item(path: &str) -> SelectedItem {
        let location = place(path);
        let name = location.file_name().expect("a name");
        SelectedItem {
            entry: Entry::new(name, Kind::File),
            location,
        }
    }

    #[test]
    fn an_address_comes_from_the_place() {
        let address = Address::from_location(&place(r"c:\Users\sam"));
        let names: Vec<_> = address
            .crumbs
            .iter()
            .map(|crumb| crumb.name.as_ref())
            .collect();
        assert_eq!(names, ["This PC", "C:", "Users", "sam"]);
        assert_eq!(address.crumbs[1].location, Some(place(r"C:\")));
        assert!(address.text.ends_with(r":\Users\sam"));
    }

    #[test]
    fn a_nav_key_ignores_how_the_path_is_written() {
        assert_eq!(
            nav_key(&place(r"C:\USERS\Sam")),
            nav_key(&place(r"c:\users\sam\"))
        );
        assert_ne!(nav_key(&place("s3://b/A/")), nav_key(&place("s3://b/a/")));
    }

    #[test]
    fn the_status_bar_counts_results() {
        let status = |found, running| {
            let state = SearchState {
                found,
                running,
                ..Default::default()
            };
            state.status().map(|status| status.text.to_string())
        };
        assert_eq!(status(None, true), None);
        assert_eq!(status(Some(1), false).as_deref(), Some("1 result"));
        assert_eq!(
            status(Some(1_214_000), true).as_deref(),
            Some("1,214,000 results, searching\u{2026}")
        );
        assert_eq!(status(Some(0), false).as_deref(), Some("0 results"));
    }

    #[test]
    fn one_selected_item_is_found_without_a_list() {
        let one = |focused_is_selected| {
            TabSelection::new(Some(item(r"C:\a.txt")), focused_is_selected, 1, || {
                vec![item(r"C:\b.txt")]
            })
            .single()
            .map(|item| item.entry.name.display().into_owned())
        };
        assert_eq!(one(true).as_deref(), Some("a.txt"));
        assert_eq!(
            one(false).as_deref(),
            Some("b.txt"),
            "Ctrl+Down left the selection behind"
        );
        assert!(TabSelection::default().single().is_none());
        assert!(TabSelection::default().items().is_empty());
    }
}
