//! What a tab is to the window: [`TabItem`], the plain data it hands over, and the registry entry of its kind.

use std::rc::Rc;

use anyhow::Result;
use bex_ui::IconSource;
use gpui::{
    AnyView, App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable, Render,
    SharedString, Subscription, Task, WeakEntity, Window,
};
use serde_json::Value;

use crate::{CommandBarLayout, MenuEntry, Workbench};

/// A view that can live in a tab.
///
/// The window draws everything around the view: the tab itself, the address, the command bar, the highlighted place in
/// the navigation pane and the status text. It asks the tab for all of that through this trait and never knows what
/// kind of tab it has. A tab therefore describes its place as plain text and breadcrumbs, not as a location of
/// `bex-core`.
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
    fn parent_title(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// The icon on the tab and before the address.
    fn icon(&self, cx: &App) -> IconSource;

    /// The tab's tooltip: the full path where there is one.
    fn full_title(&self, cx: &App) -> SharedString {
        self.title(cx)
    }

    /// What a screen reader says after the title: kind and full path, "Folder, C:\\Users\\sam\\Downloads".
    fn description(&self, cx: &App) -> SharedString {
        self.full_title(cx)
    }

    /// What the address area shows. `None` leaves it empty, for a tab without a place, such as Settings.
    fn address(&self, cx: &App) -> Option<Address>;

    /// Which ways out of the current place exist.
    fn navigation(&self, _cx: &App) -> Navigation {
        Navigation::default()
    }

    /// Goes somewhere. Only called for what [`TabItem::navigation`] and [`TabItem::address`] offered.
    fn navigate(&mut self, _to: NavigateTo, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Shows what `state` describes in this tab, as another step of its history, instead of opening a new tab for it.
    ///
    /// `state` is what this kind's factory takes. Return `false` when the tab cannot; a new tab is opened then. A click
    /// in the navigation pane arrives here, so that the pane needs to know nothing about the kinds of tabs.
    fn open_here(
        &mut self,
        _state: Option<&Value>,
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

    /// The texts at the left of the status bar.
    fn status(&self, _cx: &App) -> Vec<StatusText> {
        Vec::new()
    }

    /// The places the tab is at, for the navigation pane: the current one first, then what contains it, outwards.
    ///
    /// The pane highlights the item with the first of these keys that it shows. The keys are whatever the tab kinds and
    /// the navigation sections agree on; for folders that is the full path.
    fn nav_keys(&self, _cx: &App) -> Vec<SharedString> {
        Vec::new()
    }

    /// The search box's hint: "Search Downloads". `None` greys the box out.
    fn search_hint(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// Asked before the tab closes. A terminal that is running something wants to be asked about.
    fn before_close(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> CloseDecision {
        CloseDecision::Close
    }

    /// What to remember so that the tab can be opened again: after a restart, by "Reopen closed tab", in another window.
    /// The tab kind's factory gets it back. `None` when the tab cannot be brought back.
    fn save_state(&self, _cx: &App) -> Option<Value> {
        None
    }

    /// The tab was brought to the front, or another one was. A tab in the background stops watching and drawing.
    fn set_active(&mut self, _active: bool, _window: &mut Window, _cx: &mut Context<Self>) {}
}

/// Something the window shows about a tab has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabEvent {
    /// Title, parent title or icon.
    Title,
    /// Address, history, search hint or navigation keys. Emit [`TabEvent::Title`] too when that changed.
    Location,
    /// The command bar, or whether one of its commands is enabled: after every change of the selection.
    Commands,
    /// The status text.
    Status,
    /// The tab wants to be closed: its program ended.
    CloseRequested,
}

/// The place a tab is at, in the form the address area shows.
#[derive(Clone, PartialEq)]
pub struct Address {
    /// The folders from the outermost to the current one.
    pub crumbs: Vec<Crumb>,
    /// The same as text, for editing and copying.
    pub text: SharedString,
}

/// One folder of an [`Address`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    /// The folder's name.
    pub name: SharedString,
    /// Whether the chevron after it opens a menu of the folders inside. Off for places without any.
    pub has_menu: bool,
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

/// Where [`TabItem::navigate`] should go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigateTo {
    /// One step back in the history.
    Back,
    /// One step forward in the history.
    Forward,
    /// What contains the current place.
    Up,
    /// The same place, read again.
    Refresh,
    /// A crumb of the address, counted from the outermost.
    Crumb {
        /// Its index in [`Address::crumbs`].
        index: usize,
        /// Middle click or Ctrl: open it in a background tab instead.
        new_tab: bool,
    },
    /// What was typed into the address. Finding out what it means is the tab's business.
    Text(String),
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
}

/// A tab that should exist: a kind and the state to give its factory.
///
/// It is what session restore, "Reopen closed tab" and "New window" pass around, and it can be saved as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct TabRequest {
    /// The id of a registered [`TabKind`].
    pub kind: SharedString,
    /// What [`TabItem::save_state`] returned, or what the kind documents. `None` opens the kind's start.
    pub state: Option<Value>,
}

impl TabRequest {
    /// The start of a kind.
    pub fn new(kind: impl Into<SharedString>) -> Self {
        Self {
            kind: kind.into(),
            state: None,
        }
    }

    /// A kind with a state.
    pub fn with_state(kind: impl Into<SharedString>, state: Value) -> Self {
        Self {
            kind: kind.into(),
            state: Some(state),
        }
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
    dyn Fn(
        Option<&Value>,
        WeakEntity<Workbench>,
        &mut Window,
        &mut App,
    ) -> Result<Box<dyn TabHandle>>,
>;

type ListEntries = Rc<dyn Fn(&App) -> Vec<NewTabEntry>>;

/// A kind of tab. Register it with [`crate::register_tab_kind`].
#[derive(Clone)]
pub struct TabKind {
    /// "files", "terminal". It is saved in the session, so never rename it.
    pub id: &'static str,
    /// Where its entries go in the new-tab menu. Lower is higher up: Files 0, Terminal 100, Storage 200, S3 300.
    pub order: i32,
    /// Makes a tab from saved state.
    pub(crate) create: CreateTab,
    /// Its entries in the new-tab menu, asked for each time the menu opens.
    pub(crate) entries: ListEntries,
}

impl TabKind {
    /// A kind whose tabs are made by `create`.
    ///
    /// `create` runs on the main thread while the strip waits for it: build the entity and return. Reading belongs in
    /// [`TabItem::set_active`].
    pub fn new<T: TabItem>(
        id: &'static str,
        order: i32,
        create: impl Fn(
            Option<&Value>,
            WeakEntity<Workbench>,
            &mut Window,
            &mut App,
        ) -> Result<Entity<T>>
        + 'static,
    ) -> Self {
        Self {
            id,
            order,
            create: Rc::new(move |state, workbench, window, cx| {
                Ok(Box::new(create(state, workbench, window, cx)?))
            }),
            entries: Rc::new(|_| Vec::new()),
        }
    }

    /// Adds entries to the new-tab menu.
    pub fn entries(mut self, entries: impl Fn(&App) -> Vec<NewTabEntry> + 'static) -> Self {
        self.entries = Rc::new(entries);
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
    fn address(&self, cx: &App) -> Option<Address>;
    fn navigation(&self, cx: &App) -> Navigation;
    fn navigate(&self, to: NavigateTo, window: &mut Window, cx: &mut App);
    fn open_here(&self, state: Option<&Value>, window: &mut Window, cx: &mut App) -> bool;
    fn crumb_menu(&self, crumb: usize, window: &mut Window, cx: &mut App) -> Task<Vec<MenuEntry>>;
    fn command_bar(&self, cx: &App) -> CommandBarLayout;
    fn status(&self, cx: &App) -> Vec<StatusText>;
    fn nav_keys(&self, cx: &App) -> Vec<SharedString>;
    fn search_hint(&self, cx: &App) -> Option<SharedString>;
    fn before_close(&self, window: &mut Window, cx: &mut App) -> CloseDecision;
    fn save_state(&self, cx: &App) -> Option<Value>;
    fn set_active(&self, active: bool, window: &mut Window, cx: &mut App);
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

    fn address(&self, cx: &App) -> Option<Address> {
        self.read(cx).address(cx)
    }

    fn navigation(&self, cx: &App) -> Navigation {
        self.read(cx).navigation(cx)
    }

    fn navigate(&self, to: NavigateTo, window: &mut Window, cx: &mut App) {
        self.update(cx, |tab, cx| tab.navigate(to, window, cx));
    }

    fn open_here(&self, state: Option<&Value>, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |tab, cx| tab.open_here(state, window, cx))
    }

    fn crumb_menu(&self, crumb: usize, window: &mut Window, cx: &mut App) -> Task<Vec<MenuEntry>> {
        self.update(cx, |tab, cx| tab.crumb_menu(crumb, window, cx))
    }

    fn command_bar(&self, cx: &App) -> CommandBarLayout {
        self.read(cx).command_bar(cx)
    }

    fn status(&self, cx: &App) -> Vec<StatusText> {
        self.read(cx).status(cx)
    }

    fn nav_keys(&self, cx: &App) -> Vec<SharedString> {
        self.read(cx).nav_keys(cx)
    }

    fn search_hint(&self, cx: &App) -> Option<SharedString> {
        self.read(cx).search_hint(cx)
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
}
