//! [`Workbench`]: one window, its tabs, and where the keyboard is.

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    time::Duration,
};

use bex_core::{Location, Name};
use bex_platform::win_e::Dead;
use bex_ui::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, Splitter, Theme, TooltipLayer, TypeExt as _,
    metrics,
};
use gpui::{
    Action, App, AppContext as _, Context, DispatchPhase, Entity, EntityId, EventEmitter,
    FocusHandle, Global, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, ParentElement as _, Pixels, Render, Role,
    SharedString, StyleRefinement, Styled as _, Subscription, WeakEntity, Window,
    WindowControlArea, WindowId, canvas, div, prelude::FluentBuilder as _, px,
};

use crate::{
    AppSettings, AppState, CloseDecision, Command, CommandScope, Dialog, DialogAnswer, NavigateTo,
    OverlayId, OverlayStack, ShellLayout, TabEvent, TabHandle, TabKind, TabRequest, WindowRequest,
    actions::*,
    caption::CaptionButtons,
    command_bar::CommandBar,
    context,
    layout::Fit,
    navigation_pane::{NavFlyout, NavigationPane},
    navigation_row::NavigationRow,
    offer::{self, Case, OfferCard, OfferEvent},
    registry::{PreviewHandle, Registry},
    session, show_dialog,
    status_bar::StatusBar,
    tab_strip::TabStrip,
};

/// Something changed that more than one part of the window shows.
///
/// Status bar items, the preview and the session saver subscribe to these on the [`Workbench`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkbenchEvent {
    /// Tabs were added, removed, moved or renamed.
    TabsChanged,
    /// Another tab is in front.
    ActiveTabChanged,
    /// The tab in front changed something it shows in the bars.
    ActiveTabUpdated(TabEvent),
}

/// Where a new tab goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabPosition {
    /// At the end of the strip: `+` and Ctrl+T.
    End,
    /// Right after the current tab: made from a link or a folder. Several in a row keep their order.
    AfterCurrent,
}

/// Where a place is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenIn {
    /// In the current tab, as another step of its history. When the tab is of another kind or cannot go there, this is
    /// [`OpenIn::NewTab`]. A plain click and Enter.
    Here,
    /// In a new tab beside the current one, which comes to the front. Ctrl+Enter in the address.
    NewTab,
    /// In a new tab beside the current one, which stays in front. "Open in new tab", Ctrl+Enter on an item, and a click
    /// with the middle button or with Ctrl.
    Background,
    /// In a new window. Shift+Enter.
    NewWindow,
}

/// The parts of the window that F6 goes through, in that order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    /// What the current tab shows.
    Content,
    /// The preview pane.
    Preview,
    /// The card of the first start, while it is there.
    Offer,
    /// The tabs.
    Tabs,
    /// The address bar.
    Address,
    /// The command bar.
    Commands,
    /// The navigation pane.
    Navigation,
}

impl Pane {
    /// Every pane, in the order of F6.
    pub const ORDER: [Self; 7] = [
        Self::Content,
        Self::Preview,
        Self::Offer,
        Self::Tabs,
        Self::Address,
        Self::Commands,
        Self::Navigation,
    ];
}

struct Tab {
    handle: Box<dyn TabHandle>,
    /// What had the keyboard inside the tab when it was last in front.
    last_focus: Option<FocusHandle>,
    _events: Subscription,
}

/// The card of the first start.
struct Offer {
    card: Entity<OfferCard>,
    /// How high it was drawn last. Zero when the tab has no place for it or the window has too little room.
    height: Pixels,
    /// The tab and its place when the person said yes. The card goes when they go on from there.
    answered_at: Option<(EntityId, Option<Location>)>,
    _events: Subscription,
}

/// The list and its header keep at least so much of the window. Otherwise the card of the first start waits until the
/// window has grown.
const ROOM_FOR_LIST: Pixels = px(200.);

/// What is being closed, while there are questions about it.
struct Closing {
    /// What has not been asked yet.
    steps: VecDeque<CloseStep>,
    /// Everything goes. Then nothing is closed before the last question is answered, because Cancel means that the person
    /// wants to keep working in this window. When only some of its tabs go, each goes with its own answer.
    window: bool,
    /// The person closes the window and none of its tabs in particular. One question then speaks of the window and of
    /// all its busy tabs.
    by_window: bool,
    /// The question on the screen, and the tab it is about.
    question: Option<(OverlayId, Option<EntityId>)>,
    /// The other tabs that this question speaks of.
    answered_with_it: Vec<EntityId>,
    /// Bex starts again: when nobody objects, the window stays, and this goes on with the next one.
    then: Option<Agreed>,
}

/// What happens once everybody in a window agrees that Bex starts again.
pub(crate) type Agreed = Box<dyn FnOnce(&mut App)>;

/// Something that may have a question before it closes.
enum CloseStep {
    Tab(EntityId),
    /// One of [`crate::register_close_guard`].
    Guard(usize),
}

/// The waits between the looks at the frame of a new window. Programs that change the frames of others do it right after
/// the window opens, while it is the active one: most at once, some after a moment. Nobody looks any more after two
/// seconds.
const FRAME_LOOKS: [Duration; 4] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(1300),
];

/// One window.
///
/// Get the one of a window with [`Workbench::of`]. Everything that changes tabs can be called at any time, also from
/// inside a tab: the call returns at once and the change happens right after the current event is handled.
pub struct Workbench {
    tabs: Vec<Tab>,
    active: usize,
    /// How many tabs were opened next to the current one since it came to the front.
    opened_after_active: usize,
    closing: Option<Closing>,
    title: SharedString,

    content_focus: FocusHandle,
    preview_focus: FocusHandle,
    tab_strip: Entity<TabStrip>,
    navigation_row: Entity<NavigationRow>,
    command_bar: Entity<CommandBar>,
    navigation_pane: Entity<NavigationPane>,
    status_bar: Entity<StatusBar>,
    caption: Entity<CaptionButtons>,
    preview: Option<PreviewHandle>,
    /// Its view is on its way.
    making_preview: bool,
    nav_splitter: FocusHandle,
    tabs_splitter: FocusHandle,
    preview_splitter: FocusHandle,
    overlays: Entity<OverlayStack>,
    tooltip: Entity<TooltipLayer>,
    nav_flyout: Option<OverlayId>,
    offer: Option<Offer>,
    /// A card that came when the person was in the middle of something. It waits until that is over.
    waiting_offer: Option<Case>,
    /// A mouse button is down.
    is_pressed: bool,
    /// What Windows was told to draw behind the window: Mica, or nothing.
    on_mica: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WorkbenchEvent> for Workbench {}

/// The workbenches in the order in which their windows were opened.
#[derive(Default)]
struct Windows(Vec<(WindowId, WeakEntity<Workbench>)>);
impl Global for Windows {}

impl Workbench {
    /// Builds the contents of a window. [`crate::open_window`] does this.
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.entity();
        let windows = &mut cx.default_global::<Windows>().0;
        windows.retain(|(_, workbench)| workbench.upgrade().is_some());
        windows.push((window.window_handle().window_id(), this.downgrade()));

        let offer =
            offer::claim(this.downgrade(), cx).map(|case| Self::new_offer(case, false, window, cx));
        let content_focus = cx.focus_handle();
        let session = session::follow(&this, window, cx);
        let mut subscriptions = vec![
            cx.observe_global_in::<ShellLayout>(window, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, Self::check_mica),
            // Windows went from light to dark or back.
            cx.observe_window_appearance(window, |_, _, cx| Theme::appearance_changed(cx)),
            // The tab decides which of its parts gets the keyboard; the area around it never keeps it.
            cx.on_focus(&content_focus, window, |workbench, window, cx| {
                workbench.focus_pane(Pane::Content, window, cx);
            }),
            // What had the keyboard is gone. Without this no key would do anything.
            cx.on_focus_lost(window, |workbench, window, cx| {
                // Behind a dialog that is still open is the wrong place for it.
                let overlays = workbench.overlays.clone();
                if !overlays.update(cx, |overlays, cx| overlays.catch_focus(window, cx)) {
                    workbench.focus_pane(Pane::Content, window, cx);
                }
            }),
        ];
        subscriptions.extend(session);
        cx.spawn_in(window, async move |this, cx| {
            for wait in FRAME_LOOKS {
                cx.background_executor().timer(wait).await;
                if this.update_in(cx, Self::check_mica).is_err() {
                    return; // the window is closed
                }
            }
        })
        .detach();
        let weak = this.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.upgrade()
                .is_none_or(|this| Self::should_close(&this, window, cx))
        });

        Self {
            tabs: Vec::new(),
            active: 0,
            opened_after_active: 0,
            closing: None,
            title: SharedString::default(),
            tab_strip: cx.new(|cx| TabStrip::new(&this, window, cx)),
            navigation_row: cx.new(|cx| NavigationRow::new(&this, window, cx)),
            command_bar: cx.new(|cx| CommandBar::new(&this, window, cx)),
            navigation_pane: cx.new(|cx| NavigationPane::new(&this, cx)),
            status_bar: cx.new(|cx| StatusBar::new(&this, cx)),
            caption: cx.new(|cx| CaptionButtons::new(window, cx)),
            preview: None,
            making_preview: false,
            nav_splitter: cx.focus_handle().tab_index(0).tab_stop(true),
            tabs_splitter: cx.focus_handle().tab_index(0).tab_stop(true),
            preview_splitter: cx.focus_handle().tab_index(0).tab_stop(true),
            overlays: OverlayStack::of(window, cx),
            tooltip: TooltipLayer::of(window, cx),
            nav_flyout: None,
            offer,
            waiting_offer: None,
            is_pressed: false,
            // As `open_window` has just asked.
            on_mica: crate::window::mica(cx),
            content_focus,
            preview_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// The workbench of a window. `None` for windows that have none, such as the control gallery.
    pub fn of(window: &Window, cx: &App) -> Option<Entity<Self>> {
        let id = window.window_handle().window_id();
        let windows = &cx.try_global::<Windows>()?.0;
        let (_, workbench) = windows.iter().find(|(window, _)| *window == id)?;
        workbench.upgrade()
    }

    /// The workbenches of all open windows, the oldest first.
    pub fn all(cx: &App) -> Vec<Entity<Self>> {
        let windows = cx.try_global::<Windows>();
        windows
            .iter()
            .flat_map(|windows| &windows.0)
            .filter_map(|(_, workbench)| workbench.upgrade())
            .collect()
    }

    /// Dispatches an action as if its key had been pressed in the current tab.
    ///
    /// Buttons, menus and the palette use this. They sit outside the tab, so an action dispatched from where they are
    /// would never reach it.
    pub fn run(action: &dyn Action, window: &mut Window, cx: &mut App) {
        let Some(workbench) = Self::of(window, cx) else {
            window.dispatch_action(action.boxed_clone(), cx);
            return;
        };
        let action = action.boxed_clone();
        window.defer(cx, move |window, cx| {
            let target = {
                let workbench = workbench.read(cx);
                let in_preview = workbench.tab_in_preview(window, cx);
                let focused = window.focused(cx).filter(|_| {
                    workbench.content_focus.contains_focused(window, cx)
                        || in_preview.is_some()
                            && workbench.preview_focus.contains_focused(window, cx)
                });
                focused
                    .or_else(|| in_preview.map(|tab| tab.focus_handle(cx)))
                    .or_else(|| workbench.active_tab().map(|tab| tab.focus_handle(cx)))
            };
            match target {
                Some(handle) => handle.dispatch_action(&*action, window, cx),
                None => window.dispatch_action(action, cx),
            }
        });
    }

    // Tabs: looking

    /// The tabs from first to last.
    pub fn tabs(&self) -> impl ExactSizeIterator<Item = &dyn TabHandle> {
        self.tabs.iter().map(|tab| &*tab.handle)
    }

    /// The place of the current tab in the strip, counted from 0.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The tab in front. Only a window that is just being opened or closed has none.
    pub fn active_tab(&self) -> Option<&dyn TabHandle> {
        self.tabs.get(self.active).map(|tab| &*tab.handle)
    }

    /// What commands look at to say whether they are possible.
    pub fn command_scope(&self, window: &Window, cx: &App) -> CommandScope {
        CommandScope {
            tab: self
                .tab_in_preview(window, cx)
                .or_else(|| self.active_tab().map(TabHandle::boxed_clone)),
            preview_shown: self.is_preview_shown(window, cx),
        }
    }

    /// Whether the preview pane is on the screen: switched on, and the window is wide enough for it. The preview itself
    /// asks this, as [`Self::command_scope`] would ask it back while it is being updated.
    pub fn is_preview_shown(&self, window: &Window, cx: &App) -> bool {
        self.fit(window, cx).preview.is_some()
    }

    /// The tab behind an item in the preview, if commands are about that one now. Never while the keyboard is in the
    /// current tab.
    fn tab_in_preview(&self, window: &Window, cx: &App) -> Option<Box<dyn TabHandle>> {
        let tab = (self.preview.as_ref()?.tab)(cx)?;
        let elsewhere =
            self.content_focus.contains_focused(window, cx) || !self.is_preview_shown(window, cx);
        (!elsewhere).then_some(tab)
    }

    /// The text on every tab. Tabs with the same title add what contains them: "logs (site-a)", "logs (site-b)".
    pub fn tab_titles(&self, cx: &App) -> Vec<SharedString> {
        let titles: Vec<SharedString> = self.tabs().map(|tab| tab.title(cx)).collect();
        let mut seen: HashMap<&SharedString, usize> = HashMap::new();
        for title in &titles {
            *seen.entry(title).or_default() += 1;
        }
        self.tabs()
            .zip(&titles)
            .map(|(tab, title)| {
                if seen[title] < 2 {
                    return title.clone();
                }
                match tab.parent_title(cx) {
                    Some(parent) => format!("{title} ({parent})").into(),
                    None => title.clone(),
                }
            })
            .collect()
    }

    /// Whether [`Workbench::reopen_closed_tab`] has something to open. All windows share the closed tabs.
    pub fn has_closed_tabs(&self, cx: &App) -> bool {
        !AppState::get(cx).closed_tabs.is_empty()
    }

    /// What it takes to open this window again.
    pub fn session(&self, window: &Window, cx: &App) -> WindowRequest {
        let mut request = WindowRequest {
            bounds: Some(window.window_bounds()),
            ..WindowRequest::default()
        };
        for (index, tab) in self.tabs().enumerate() {
            if index == self.active {
                request.active = request.tabs.len();
            }
            if let Some(tab) = tab.to_request(cx) {
                request.tabs.push(tab);
            }
        }
        request
    }

    // Tabs: changing

    /// Opens a tab and shows it, or opens it behind the current one.
    pub fn open_tab(
        &mut self,
        request: TabRequest,
        position: TabPosition,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(handle) = Self::create_tab(&this, &request, window, cx) else {
                return;
            };
            if let Some(index) = Self::insert_tab(&this, handle, position, window, cx)
                && let Some(this) = this.upgrade()
                && (show || this.read(cx).tabs.len() == 1)
            {
                Self::show_tab(&this, index, None, false, window, cx);
            }
        });
    }

    /// Fills a new window. The tabs are all there at once, and only the one in front is told to load.
    ///
    /// This is no method of a borrowed workbench: tabs and status bar items may look at the window they are made for. It
    /// is not put off either, because the first frame is drawn before anything that is.
    pub(crate) fn fill(
        this: &Entity<Self>,
        request: &WindowRequest,
        window: &mut Window,
        cx: &mut App,
    ) {
        let status_bar = this.read(cx).status_bar.clone();
        StatusBar::add_items(&status_bar, this, window, cx);
        let weak = this.downgrade();
        let mut front = 0;
        for (index, tab) in request.tabs.iter().enumerate() {
            // A tab whose crate is gone or whose state is damaged is left out.
            let Some(handle) = Self::create_tab(&weak, tab, window, cx) else {
                continue;
            };
            let place = Self::insert_tab(&weak, handle, TabPosition::End, window, cx);
            if index <= request.active {
                front = place.unwrap_or(front);
            }
        }
        if this.read(cx).tabs.is_empty() {
            let tab =
                default_tab(None, cx).and_then(|tab| Self::create_tab(&weak, &tab, window, cx));
            match tab {
                Some(handle) => {
                    Self::insert_tab(&weak, handle, TabPosition::End, window, cx);
                }
                None => log::error!("there is no tab to open the window with"),
            }
        }
        Self::show_tab(this, front, None, false, window, cx);
    }

    fn create_tab(
        this: &WeakEntity<Self>,
        request: &TabRequest,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Box<dyn TabHandle>> {
        let kind = Registry::get(cx)
            .tab_kinds
            .iter()
            .find(|kind| kind.id == request.kind.as_ref())
            .cloned();
        let Some(kind) = kind else {
            log::error!("no crate registered the tab kind {:?}", request.kind);
            return None;
        };
        (kind.create)(request, this.clone(), window, cx)
            .inspect_err(|error| log::error!("could not open a {:?} tab: {error:#}", request.kind))
            .ok()
    }

    /// Opens the tab that Settings say a new tab shows: Home, unless changed.
    pub fn open_default_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active_tab().and_then(|tab| tab.location(cx));
        match default_tab(current.as_ref(), cx) {
            Some(request) => self.open_tab(request, TabPosition::End, true, window, cx),
            None => log::error!("no crate registered a tab kind, so there is nothing to open"),
        }
    }

    /// Shows a place: a click in the navigation pane, a recent folder, "Open file location".
    ///
    /// The kind of tab is found by [`crate::TabKind::serves`]. `select` is the item to select there, once it is loaded.
    /// Nothing happens for a place that no kind serves.
    pub fn open_location(
        &mut self,
        location: Location,
        select: Option<Name>,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match TabRequest::for_location(&location, cx) {
            Some(request) => self.open(request.select(select), open_in, window, cx),
            None => log::error!("no tab kind serves {location}"),
        }
    }

    /// Opens what a request describes. For a tab that is more than a place: a terminal with a certain shell, the storage
    /// map of a drive. For places there is [`Workbench::open_location`].
    pub fn open(
        &mut self,
        request: TabRequest,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let single = |kind: &TabKind| kind.single && kind.id == request.kind.as_ref();
        if open_in != OpenIn::NewWindow
            && Registry::get(cx).tab_kinds.iter().any(single)
            && let Some(index) =
                (self.tabs.iter()).position(|tab| tab.handle.kind(cx) == request.kind.as_ref())
        {
            self.activate_tab(index, window, cx);
            return;
        }
        match open_in {
            OpenIn::Here => {}
            OpenIn::NewTab | OpenIn::Background => {
                let show = open_in == OpenIn::NewTab;
                self.open_tab(request, TabPosition::AfterCurrent, show, window, cx);
                return;
            }
            OpenIn::NewWindow => {
                Self::open_beside(Some(request), window, cx);
                return;
            }
        }
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(this) = this.upgrade() else {
                return;
            };
            let tab = this.read(cx).active_tab().map(TabHandle::boxed_clone);
            let went = tab.is_some_and(|tab| {
                tab.kind(cx) == request.kind.as_ref() && tab.open_here(&request, window, cx)
            });
            if !went {
                this.update(cx, |workbench, cx| {
                    workbench.open(request, OpenIn::NewTab, window, cx);
                });
            }
        });
    }

    /// Opens a folder that the current tab is inside of. It stays in the same kind of tab if that can show it: a crumb of
    /// a storage map opens another map.
    pub(crate) fn open_outer(
        &mut self,
        location: Location,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_kind = self
            .active_tab()
            .map(|tab| tab.kind(cx))
            .and_then(|id| {
                let kinds = &Registry::get(cx).tab_kinds;
                kinds.iter().find(|kind| kind.id == id)
            })
            .filter(|kind| (kind.serves)(&location))
            .map(|kind| kind.id);
        match same_kind {
            Some(kind) => {
                let request = TabRequest::new(kind).location(location);
                self.open(request, open_in, window, cx);
            }
            None => self.open_location(location, None, open_in, window, cx),
        }
    }

    /// Puts a tab into the strip, behind the current one, and returns its place.
    fn insert_tab(
        this: &WeakEntity<Self>,
        handle: Box<dyn TabHandle>,
        position: TabPosition,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let id = handle.entity_id();
        let weak = this.clone();
        let events = handle.subscribe(
            window,
            cx,
            Box::new(move |event, window, cx| {
                weak.update(cx, |workbench, cx| {
                    workbench.on_tab_event(id, event, window, cx);
                })
                .ok();
            }),
        );
        this.update(cx, |workbench, cx| {
            let end = workbench.tabs.len();
            let index = match position {
                TabPosition::AfterCurrent if end > 0 => {
                    workbench.opened_after_active += 1;
                    (workbench.active + workbench.opened_after_active).min(end)
                }
                _ => end,
            };
            workbench.tabs.insert(
                index,
                Tab {
                    handle,
                    last_focus: None,
                    _events: events,
                },
            );
            cx.emit(WorkbenchEvent::TabsChanged);
            index
        })
        .ok()
    }

    /// Brings a tab to the front and puts the keyboard in it, where it was in it before. What is typed next goes to the
    /// tab that the person sees, wherever the keyboard was.
    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.bring_to_front(index, false, window, cx);
    }

    /// The same for Enter and Space on a tab that has the keyboard: it stays there, so that the arrows go on from it.
    pub(crate) fn activate_focused_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bring_to_front(index, true, window, cx);
    }

    fn bring_to_front(
        &mut self,
        index: usize,
        keyboard_stays: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity();
        window.defer(cx, move |window, cx| {
            let previous = this.read(cx).active;
            if index == previous {
                // It can have been scrolled out of the strip.
                let strip = this.read(cx).tab_strip.clone();
                strip.update(cx, |strip, cx| strip.reveal(index, cx));
                this.update(cx, |workbench, cx| {
                    let is_inside = workbench.content_focus.contains_focused(window, cx);
                    // A name that is being edited in the tab stays as it is.
                    if !keyboard_stays && !is_inside {
                        workbench.focus_pane(Pane::Content, window, cx);
                    }
                });
            } else if index < this.read(cx).tabs.len() {
                Self::show_tab(&this, index, Some(previous), keyboard_stays, window, cx);
            }
        });
    }

    /// Makes `index` the current tab. `previous` is the one that was in front and still exists. The keyboard goes into the
    /// tab, unless `keyboard_stays`.
    ///
    /// No entity is borrowed while the tabs hear about it, so they can use the workbench freely.
    fn show_tab(
        this: &Entity<Self>,
        index: usize,
        previous: Option<usize>,
        keyboard_stays: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (old, new) = this.update(cx, |workbench, cx| {
            let previous = previous.or((index != workbench.active).then_some(workbench.active));
            if workbench.content_focus.contains_focused(window, cx)
                && let Some(tab) = previous.and_then(|index| workbench.tabs.get_mut(index))
            {
                tab.last_focus = window.focused(cx);
            }
            workbench.active = index;
            workbench.opened_after_active = 0;
            workbench.leave_offer(cx);
            cx.emit(WorkbenchEvent::ActiveTabChanged);
            cx.notify();
            let handle = |index: usize| {
                workbench
                    .tabs
                    .get(index)
                    .map(|tab: &Tab| tab.handle.boxed_clone())
            };
            (previous.and_then(handle), handle(index))
        });
        if let Some(old) = old {
            old.set_active(false, window, cx);
            let overlays = this.read(cx).overlays.clone();
            overlays.update(cx, |overlays, cx| {
                overlays.tab_hidden(old.entity_id(), window, cx);
            });
        }
        let Some(new) = new else {
            return;
        };
        new.set_active(true, window, cx);
        this.update(cx, |workbench, cx| {
            workbench.update_title(window, cx);
            if !keyboard_stays {
                workbench.focus_pane(Pane::Content, window, cx);
            }
        });
    }

    /// Closes a tab, after asking when it is busy. Closing the last one closes the window.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(index) {
            let id = tab.handle.entity_id();
            self.close_tabs(vec![id], window, cx);
        }
    }

    /// Closes several tabs: "Close other tabs". Those that are not busy go at once. The others are asked about one after
    /// the other, until the person cancels.
    pub fn close_tabs(&mut self, ids: Vec<EntityId>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            Self::begin_close(&this, &ids, false, window, cx);
        });
    }

    /// Closes the tab with this entity id.
    pub fn close_tab_by_id(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.index_of(id) {
            self.close_tab(index, window, cx);
        }
    }

    fn remove_tab(this: &WeakEntity<Self>, id: EntityId, window: &mut Window, cx: &mut App) {
        let Some(this) = this.upgrade() else {
            return;
        };
        let Some(index) = this.read(cx).index_of(id) else {
            return;
        };
        let request = this.read(cx).tabs[index].handle.to_request(cx);
        let (was_active, next) = this.update(cx, |workbench, cx| {
            workbench.tabs.remove(index);
            if let Some(request) = request {
                AppState::update(cx, |state| state.tab_closed(session::tab_state(&request)));
            }
            let was_active = index == workbench.active;
            if index < workbench.active {
                workbench.active -= 1;
            } else if index <= workbench.active + workbench.opened_after_active {
                workbench.opened_after_active = workbench.opened_after_active.saturating_sub(1);
            }
            cx.emit(WorkbenchEvent::TabsChanged);
            // The tab on the right moves into the place of the closed one. At the end there is only the left one.
            (
                was_active,
                index.min(workbench.tabs.len().saturating_sub(1)),
            )
        });
        if was_active {
            this.update(cx, |workbench, _| workbench.active = next);
            Self::show_tab(&this, next, None, false, window, cx);
        } else {
            // Another tab with the same name may be gone, so this one's title may be shorter now.
            this.update(cx, |workbench, cx| workbench.update_title(window, cx));
        }
        let overlays = this.read(cx).overlays.clone();
        overlays.update(cx, |overlays, cx| overlays.tab_closed(id, window, cx));
        // Its program ended while the person was asked about it. That question is gone; the next one can come.
        let answered = this.update(cx, |workbench, _| {
            let closing = workbench.closing.as_mut();
            closing.is_some_and(|closing| {
                closing
                    .question
                    .take_if(|(_, tab)| *tab == Some(id))
                    .is_some()
            })
        });
        if answered {
            Self::continue_close(&this.downgrade(), window, cx);
        }
    }

    // Closing, with questions

    fn begin_close(
        this: &WeakEntity<Self>,
        ids: &[EntityId],
        by_window: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(workbench) = this.upgrade() else {
            return;
        };
        if workbench.read(cx).is_asking(cx) {
            // One question at a time. It is in front of everything, so this was the close button of the window.
            return;
        }
        let tabs: Vec<_> = workbench
            .read(cx)
            .tabs()
            .filter(|tab| ids.contains(&tab.entity_id()))
            .map(TabHandle::boxed_clone)
            .collect();
        if tabs.is_empty() {
            return;
        }
        let whole_window = tabs.len() == workbench.read(cx).tabs.len();
        let mut steps = VecDeque::new();
        for tab in tabs {
            let id = tab.entity_id();
            if whole_window || tab.before_close(window, cx) != CloseDecision::Close {
                steps.push_back(CloseStep::Tab(id));
            } else {
                Self::remove_tab(this, id, window, cx);
            }
        }
        if whole_window {
            steps.extend(guard_steps(cx));
        }
        Self::close_in_steps(this, steps, whole_window, by_window, window, cx);
    }

    /// Asks in this window what closing it would ask, and closes nothing. `then` is called when nobody objects.
    /// `guards`: also what is asked for the last window.
    pub(crate) fn ask_before_restart(
        this: &Entity<Self>,
        guards: bool,
        then: Agreed,
        window: &mut Window,
        cx: &mut App,
    ) {
        if this.read(cx).is_asking(cx) {
            return;
        }
        let mut steps: VecDeque<_> = (this.read(cx).tabs())
            .map(|tab| CloseStep::Tab(tab.entity_id()))
            .collect();
        if guards {
            steps.extend(guard_steps(cx));
        }
        this.update(cx, |workbench, _| {
            workbench.closing = Some(Closing {
                steps,
                window: true,
                by_window: true,
                question: None,
                answered_with_it: Vec::new(),
                then: Some(then),
            });
        });
        Self::continue_close(&this.downgrade(), window, cx);
    }

    /// For a question of [`crate::register_close_guard`]: all of Bex is about to end and to start again, and not only this
    /// window.
    pub fn is_restarting(&self) -> bool {
        (self.closing.as_ref()).is_some_and(|closing| closing.then.is_some())
    }

    fn close_in_steps(
        this: &WeakEntity<Self>,
        steps: VecDeque<CloseStep>,
        whole_window: bool,
        by_window: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        this.update(cx, |workbench, _| {
            workbench.closing = Some(Closing {
                steps,
                window: whole_window,
                by_window,
                question: None,
                answered_with_it: Vec::new(),
                then: None,
            });
        })
        .ok();
        Self::continue_close(this, window, cx);
    }

    /// Goes on to the next question. After the last one it does what was asked for.
    fn continue_close(this: &WeakEntity<Self>, window: &mut Window, cx: &mut App) {
        loop {
            let Some(workbench) = this.upgrade() else {
                return;
            };
            let next = workbench.update(cx, |workbench, _| {
                let closing = workbench.closing.as_mut()?;
                closing
                    .question
                    .is_none()
                    .then(|| (closing.steps.pop_front(), closing.window, closing.by_window))
            });
            let Some((step, whole_window, by_window)) = next else {
                return;
            };
            let Some(step) = step else {
                let closing = workbench.update(cx, |workbench, _| workbench.closing.take());
                if let Some(then) = closing.and_then(|closing| closing.then) {
                    cx.defer(then);
                } else if whole_window {
                    session::closing(window, cx);
                    window.remove_window();
                }
                return;
            };
            let (tab, decision) = match step {
                CloseStep::Tab(id) => {
                    let tab = workbench
                        .read(cx)
                        .index_of(id)
                        .map(|index| workbench.read(cx).tabs[index].handle.boxed_clone());
                    // It can be gone since it was its turn.
                    let Some(tab) = tab else {
                        continue;
                    };
                    let mut decision = tab.before_close(window, cx);
                    if by_window {
                        decision = Self::ask_for_window(&workbench, decision, window, cx);
                    }
                    (Some(id), decision)
                }
                CloseStep::Guard(index) => {
                    let guard = Registry::get(cx).close_guards.get(index).cloned();
                    let Some((_, guard)) = guard else {
                        continue;
                    };
                    (None, guard(&workbench, window, cx))
                }
            };
            let id = if tab.is_some() {
                "closetab"
            } else {
                "closewindow"
            };
            let question = match decision {
                CloseDecision::Close => None,
                CloseDecision::Ask {
                    title,
                    message,
                    confirm,
                } => {
                    let dialog = Dialog::new(id, title, confirm).message(message);
                    Some((dialog, DialogAnswer::Primary, None))
                }
                CloseDecision::AskOrWait {
                    title,
                    message,
                    wait,
                    on_wait,
                    confirm,
                    stay,
                } => {
                    let dialog = Dialog::new(id, title, wait)
                        .message(message)
                        .secondary(confirm)
                        .cancel(stay);
                    Some((dialog, DialogAnswer::Secondary, Some(on_wait)))
                }
            };
            match (question, tab) {
                (Some((dialog, closes, on_wait)), _) => {
                    // The person should see what they are asked about.
                    if let Some(index) = tab.and_then(|id| workbench.read(cx).index_of(id)) {
                        let previous = workbench.read(cx).active;
                        if index != previous {
                            Self::show_tab(&workbench, index, Some(previous), false, window, cx);
                        }
                    }
                    let this = this.clone();
                    let mut dialog = dialog.on_answer(move |answer, window, cx| {
                        Self::close_answered(&this, tab, answer == closes, window, cx);
                        if let (DialogAnswer::Primary, Some(on_wait)) = (answer, on_wait) {
                            (on_wait.0)(window, cx);
                        }
                    });
                    if let Some(tab) = tab {
                        dialog = dialog.for_tab(tab);
                    }
                    if by_window {
                        dialog = dialog.id("closewindow");
                    }
                    if workbench.read(cx).is_restarting() {
                        // It may be behind the one where somebody pressed "Restart".
                        window.activate_window();
                    }
                    let question = show_dialog(dialog, window, cx);
                    workbench.update(cx, |workbench, _| {
                        if let Some(closing) = &mut workbench.closing {
                            closing.question = Some((question, tab));
                        }
                    });
                }
                (None, Some(tab)) if !whole_window => {
                    Self::let_tab_go(this, tab, window, cx);
                }
                (None, _) => {}
            }
        }
    }

    /// Makes the question of a busy tab the one of its window. It names what the other busy tabs do too, because its button
    /// closes them all.
    fn ask_for_window(
        this: &Entity<Self>,
        decision: CloseDecision,
        window: &mut Window,
        cx: &mut App,
    ) -> CloseDecision {
        /// Of more tabs only the number is told.
        const NAMED: usize = 3;
        let CloseDecision::Ask { message, .. } = decision else {
            return decision;
        };
        let workbench = this.read(cx);
        let left = workbench
            .closing
            .iter()
            .flat_map(|closing| &closing.steps)
            .filter_map(|step| match step {
                CloseStep::Tab(id) => workbench.index_of(*id),
                CloseStep::Guard(_) => None,
            });
        let left: Vec<_> = left
            .map(|index| workbench.tabs[index].handle.boxed_clone())
            .collect();
        let (mut messages, mut others) = (vec![message], Vec::new());
        for tab in left {
            if let CloseDecision::Ask { message, .. } = tab.before_close(window, cx) {
                others.push(tab.entity_id());
                if !messages.contains(&message) {
                    messages.push(message);
                }
            }
        }
        this.update(cx, |workbench, _| {
            if let Some(closing) = &mut workbench.closing {
                closing.answered_with_it = others;
            }
        });
        let mut message = messages[..messages.len().min(NAMED)].join(" ");
        match messages.len().saturating_sub(NAMED) {
            0 => {}
            1 => message.push_str(" 1 more tab is busy."),
            more => message.push_str(&format!(" {more} more tabs are busy.")),
        }
        let (title, confirm) = if this.read(cx).is_restarting() {
            ("Restart Bex?", "Restart")
        } else {
            ("Close this window?", "Close window")
        };
        CloseDecision::Ask {
            title: title.into(),
            message: message.into(),
            confirm: confirm.into(),
        }
    }

    fn close_answered(
        this: &WeakEntity<Self>,
        tab: Option<EntityId>,
        close: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let whole_window = this.update(cx, |workbench, _| {
            if !close {
                workbench.closing = None;
            }
            let closing = workbench.closing.as_mut()?;
            closing.question = None;
            let asked = std::mem::take(&mut closing.answered_with_it);
            closing
                .steps
                .retain(|step| !matches!(step, CloseStep::Tab(id) if asked.contains(id)));
            Some(closing.window)
        });
        let Ok(Some(whole_window)) = whole_window else {
            return;
        };
        if let Some(tab) = tab.filter(|_| !whole_window) {
            Self::let_tab_go(this, tab, window, cx);
        }
        Self::continue_close(this, window, cx);
    }

    /// Closes a tab that has nothing more to ask. The last one takes the window with it, and that can have questions of its
    /// own: file operations are still running.
    fn let_tab_go(this: &WeakEntity<Self>, id: EntityId, window: &mut Window, cx: &mut App) {
        let Some(workbench) = this.upgrade() else {
            return;
        };
        let is_last = {
            let workbench = workbench.read(cx);
            workbench.tabs.len() == 1 && workbench.index_of(id).is_some()
        };
        if !is_last {
            Self::remove_tab(this, id, window, cx);
            return;
        }
        let overlays = workbench.read(cx).overlays.clone();
        overlays.update(cx, |overlays, cx| overlays.tab_closed(id, window, cx));
        Self::close_in_steps(this, guard_steps(cx).collect(), true, false, window, cx);
    }

    /// Whether a question about closing is on the screen.
    fn is_asking(&self, cx: &App) -> bool {
        self.closing
            .as_ref()
            .and_then(|closing| closing.question)
            .is_some_and(|(question, _)| self.overlays.read(cx).is_open(question))
    }

    /// Closes the window the way its close button does: busy tabs and running operations are asked about first.
    pub fn close_window(window: &mut Window, cx: &mut App) {
        // It is called from inside all kinds of views, and the questions may look at any of them.
        window.defer(cx, |window, cx| match Self::of(window, cx) {
            Some(this) => Self::begin_close_window(&this, window, cx),
            None => window.remove_window(),
        });
    }

    fn begin_close_window(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let ids: Vec<_> = this.read(cx).tabs().map(|tab| tab.entity_id()).collect();
        if ids.is_empty() {
            window.remove_window();
        } else {
            Self::begin_close(&this.downgrade(), &ids, true, window, cx);
        }
    }

    /// Windows wants to know at once whether it can close the window. When somebody has a question, the answer is no; the
    /// window closes itself after the questions.
    fn should_close(this: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let tabs: Vec<_> = this.read(cx).tabs().map(TabHandle::boxed_clone).collect();
        let guards = Registry::get(cx).close_guards.clone();
        let nobody_asks = tabs
            .iter()
            .all(|tab| tab.before_close(window, cx) == CloseDecision::Close)
            && guards
                .iter()
                .all(|(_, guard)| guard(this, window, cx) == CloseDecision::Close);
        if nobody_asks {
            session::closing(window, cx);
        } else {
            Self::close_window(window, cx);
        }
        nobody_asks
    }

    /// Moves a tab to another place in the strip.
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.active_tab().map(|tab| tab.entity_id());
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = active.and_then(|id| self.index_of(id)).unwrap_or(0);
        self.opened_after_active = 0;
        cx.emit(WorkbenchEvent::TabsChanged);
    }

    /// Opens the tab that was closed last, in whichever window that was.
    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut last = None;
        AppState::update(cx, |state| last = state.closed_tabs.pop());
        if let Some(tab) = last {
            let request = session::tab_request(&tab);
            self.open_tab(request, TabPosition::End, true, window, cx);
        }
    }

    /// Opens a copy of a tab right after the current one.
    pub fn duplicate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(index)
            && let Some(request) = tab.handle.to_request(cx)
        {
            self.open_tab(request, TabPosition::AfterCurrent, true, window, cx);
        }
    }

    /// Goes back, forward, up or somewhere else in the current tab.
    pub fn navigate(&mut self, to: NavigateTo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().map(TabHandle::boxed_clone) else {
            return;
        };
        window.defer(cx, move |window, cx| {
            let navigation = tab.navigation(cx);
            let possible = match to {
                NavigateTo::Back => navigation.back,
                NavigateTo::Forward => navigation.forward,
                NavigateTo::Up => navigation.up,
                NavigateTo::Refresh => navigation.refresh,
                NavigateTo::Crumb(_) | NavigateTo::History(_) => true,
            };
            if possible {
                tab.navigate(to, window, cx);
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn parts(
        &self,
    ) -> (
        &Entity<TabStrip>,
        &Entity<NavigationRow>,
        &Entity<NavigationPane>,
    ) {
        (&self.tab_strip, &self.navigation_row, &self.navigation_pane)
    }

    fn index_of(&self, id: EntityId) -> Option<usize> {
        self.tabs().position(|tab| tab.entity_id() == id)
    }

    fn on_tab_event(
        &mut self,
        id: EntityId,
        event: TabEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_active = self.active_tab().is_some_and(|tab| tab.entity_id() == id);
        match event {
            TabEvent::CloseRequested => {
                let this = cx.weak_entity();
                window.defer(cx, move |window, cx| {
                    Self::let_tab_go(&this, id, window, cx);
                });
                return;
            }
            TabEvent::Title => {
                cx.emit(WorkbenchEvent::TabsChanged);
                self.update_title(window, cx);
            }
            _ => {}
        }
        if is_active {
            if event == TabEvent::Location {
                self.leave_offer(cx);
            }
            cx.emit(WorkbenchEvent::ActiveTabUpdated(event));
        }
    }

    fn update_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = match self.tab_titles(cx).get(self.active) {
            Some(title) => format!("{title} - Bex").into(),
            None => "Bex".into(),
        };
        if self.title != title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    // The keyboard

    /// The pane that has the keyboard. `None` when it is in an overlay or the status bar.
    pub fn focused_pane(&self, window: &Window, cx: &App) -> Option<Pane> {
        Pane::ORDER
            .into_iter()
            .find(|pane| self.pane_handle(*pane, cx).contains_focused(window, cx))
    }

    fn pane_handle(&self, pane: Pane, cx: &App) -> FocusHandle {
        match pane {
            Pane::Content => self.content_focus.clone(),
            Pane::Preview => self.preview_focus.clone(),
            // Without a card nothing has this one.
            Pane::Offer => match &self.offer {
                Some(offer) => offer.card.read(cx).focus_handle().clone(),
                None => cx.focus_handle(),
            },
            Pane::Tabs => self.tab_strip.read(cx).focus_handle.clone(),
            Pane::Address => self.navigation_row.read(cx).focus_handle.clone(),
            Pane::Commands => self.command_bar.read(cx).focus_handle.clone(),
            Pane::Navigation => self.navigation_pane.read(cx).focus_handle.clone(),
        }
    }

    fn is_shown(&self, pane: Pane, window: &Window, cx: &App) -> bool {
        let fit = self.fit(window, cx);
        match pane {
            Pane::Content | Pane::Tabs | Pane::Address => true,
            Pane::Preview => fit.preview.is_some(),
            Pane::Offer => self.offer_height() > px(0.),
            Pane::Commands => self
                .active_tab()
                .is_some_and(|tab| !tab.command_bar(cx).is_empty()),
            Pane::Navigation => fit.nav_pane,
        }
    }

    /// Puts the keyboard in a pane, where it was in it before.
    pub fn focus_pane(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(this) = this.upgrade() else {
                return;
            };
            match pane {
                Pane::Content => {
                    let target = {
                        let workbench = this.read(cx);
                        let tab = workbench.tabs.get(workbench.active);
                        tab.map(|tab| {
                            tab.last_focus
                                .clone()
                                .unwrap_or_else(|| tab.handle.focus_handle(cx))
                        })
                    };
                    if let Some(target) = target {
                        let overlays = this.read(cx).overlays.clone();
                        overlays.update(cx, |overlays, cx| {
                            overlays.focus_below(target, window, cx);
                        });
                    }
                    // Used once. If it is not on the screen any more, the focus is lost and comes back here.
                    this.update(cx, |workbench, _| {
                        let active = workbench.active;
                        if let Some(tab) = workbench.tabs.get_mut(active) {
                            tab.last_focus = None;
                        }
                    });
                }
                Pane::Preview => {
                    let workbench = this.read(cx);
                    let handle = workbench
                        .preview
                        .as_ref()
                        .map_or(&workbench.preview_focus, |preview| &preview.focus)
                        .clone();
                    window.focus(&handle, cx);
                }
                Pane::Offer => {
                    let offer = this.read(cx).offer.as_ref();
                    let button = offer.map(|offer| offer.card.read(cx).first_button().clone());
                    if let Some(button) = button {
                        window.focus(&button, cx);
                    }
                }
                Pane::Tabs => {
                    let strip = this.read(cx).tab_strip.clone();
                    strip.update(cx, |strip, cx| strip.focus(window, cx));
                }
                Pane::Address => {
                    let row = this.read(cx).navigation_row.clone();
                    row.update(cx, |row, cx| row.focus_address(window, cx));
                }
                Pane::Commands => {
                    let bar = this.read(cx).command_bar.clone();
                    bar.update(cx, |bar, cx| bar.focus(window, cx));
                }
                Pane::Navigation => {
                    let pane = this.read(cx).navigation_pane.clone();
                    pane.update(cx, |pane, cx| pane.focus(window, cx));
                }
            }
        });
    }

    /// F6 and Shift+F6.
    fn cycle_pane(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = Pane::ORDER.len();
        let mut index = self
            .focused_pane(window, cx)
            .and_then(|pane| Pane::ORDER.iter().position(|other| *other == pane))
            .unwrap_or(0);
        for _ in 0..count {
            index = (index + if forward { 1 } else { count - 1 }) % count;
            let pane = Pane::ORDER[index];
            if self.is_shown(pane, window, cx) {
                self.focus_pane(pane, window, cx);
                return;
            }
        }
    }

    // The navigation pane in a narrow window

    /// Shows the navigation pane over the list, for windows too narrow to have it beside the list.
    pub(crate) fn toggle_nav_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_nav_flyout(window, cx) {
            return;
        }
        let layout = ShellLayout::get(cx);
        let top = self.top_height(cx);
        let bounds = gpui::Bounds {
            origin: gpui::point(layout.side_width(), top),
            size: gpui::size(
                layout.nav_width,
                window.viewport_size().height - top - cx.theme().sizes.statusbar_height,
            ),
        };
        let pane = self.navigation_pane.clone();
        window.defer(cx, move |window, cx| {
            let flyout = cx.new(|cx| NavFlyout::new(pane.clone(), cx));
            let mut options = crate::OverlayOptions::flyout(
                crate::Placement::Fixed(bounds),
                crate::OverlayMotion::None,
            );
            // It stands against the edge of the window, so it has its own corners and its own shadow.
            options.elevation = None;
            let id = crate::show_overlay(flyout, options, window, cx);
            pane.update(cx, |pane, cx| pane.focus(window, cx));
            if let Some(workbench) = Self::of(window, cx) {
                workbench.update(cx, |workbench, _| workbench.nav_flyout = Some(id));
            }
        });
    }

    /// Closes it again. Returns whether it was open.
    pub(crate) fn close_nav_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.nav_flyout.take() else {
            return false;
        };
        if !self.overlays.read(cx).is_open(id) {
            return false;
        }
        let overlays = self.overlays.clone();
        window.defer(cx, move |window, cx| {
            overlays.update(cx, |overlays, cx| overlays.close(id, window, cx));
        });
        true
    }

    /// Height of everything above the list.
    fn top_height(&self, cx: &App) -> Pixels {
        let title_bar = if ShellLayout::get(cx).side_tabs {
            Pixels::ZERO
        } else {
            metrics::TITLEBAR_HEIGHT
        };
        let commands = if self.has_command_bar(cx) {
            metrics::COMMANDBAR_HEIGHT
        } else {
            Pixels::ZERO
        };
        title_bar + metrics::NAVROW_HEIGHT + commands
    }

    /// What the window shows now: what it has room for, less what the current tab does not want beside it.
    fn fit(&self, window: &Window, cx: &App) -> Fit {
        let mut fit = ShellLayout::get(cx).fit(window);
        if self.active_tab().is_some_and(|tab| tab.fills_window(cx)) {
            fit.nav_pane = false;
        }
        if !self.leaves_preview(cx) {
            fit.preview = None;
        }
        fit
    }

    /// Whether the current tab has a place for the preview pane.
    fn leaves_preview(&self, cx: &App) -> bool {
        self.active_tab().is_none_or(|tab| tab.leaves_preview(cx))
    }

    fn has_command_bar(&self, cx: &App) -> bool {
        self.active_tab()
            .is_some_and(|tab| !tab.command_bar(cx).is_empty())
    }

    // The card of the first start

    fn new_offer(case: Case, is_late: bool, window: &mut Window, cx: &mut Context<Self>) -> Offer {
        let card = cx.new(|cx| OfferCard::new(case, is_late, window, cx));
        let events = cx.subscribe_in(&card, window, Self::on_offer_event);
        Offer {
            card,
            height: Pixels::ZERO,
            answered_at: None,
            _events: events,
        }
    }

    /// How high the card is that stands above the status bar, or zero. What hangs over the lower edge of the window keeps
    /// away from its buttons.
    pub fn offer_height(&self) -> Pixels {
        self.offer
            .as_ref()
            .map_or(Pixels::ZERO, |offer| offer.height)
    }

    /// Something to offer that wasn't known when the window was opened.
    pub(crate) fn offer_late(&mut self, case: Case, cx: &mut Context<Self>) {
        // Win+E is offered again at the next start.
        if !case.is_update() && self.waiting_offer.as_ref().is_some_and(Case::is_update) {
            return;
        }
        self.waiting_offer = Some(case);
        cx.notify();
    }

    /// Shows the card that waits, unless the person is in the middle of something. Every frame tries it again, and there
    /// is one when a menu or a dialog closes, when a field loses the keyboard and when a button comes up.
    fn show_waiting_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_busy = self.is_pressed
            || !self.overlays.read(cx).is_empty()
            || (window.context_stack().iter()).any(|context| context.contains(context::TEXT_FIELD));
        if is_busy {
            return;
        }
        let shown = self.offer.as_ref().map(|offer| offer.card.read(cx));
        let about_update = shown.map(OfferCard::is_update);
        // What is about Win+E may take the place of its own kind only, and the news of an update waits for its turn.
        let Some(case) =
            (self.waiting_offer).take_if(|case| match (about_update, case.is_update()) {
                (None, _) => true,
                (Some(shown), waits) => shown == waits,
            })
        else {
            return;
        };
        self.offer = Some(Self::new_offer(case, true, window, cx));
        cx.notify();
        if let Some(tab) = self.active_tab().map(TabHandle::boxed_clone) {
            window.defer(cx, move |window, cx| tab.keep_focus_in_view(window, cx));
        }
    }

    fn on_offer_event(
        &mut self,
        card: &Entity<OfferCard>,
        event: &OfferEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            OfferEvent::Changed => {
                let at = self
                    .active_tab()
                    .filter(|_| card.read(cx).is_done())
                    .map(|tab| (tab.entity_id(), tab.location(cx)));
                if let Some(offer) = &mut self.offer {
                    offer.answered_at = at;
                }
                cx.notify();
            }
            OfferEvent::ShowExe => {
                let exe = bex_platform::win_e::this_exe().ok();
                let exe = exe.and_then(|exe| bex_core::path::LocalPath::from_path(&exe));
                if let Some((folder, name)) =
                    exe.and_then(|exe| Some((exe.parent()?, exe.name_or_root())))
                {
                    let folder = Location::Local(folder);
                    self.open_location(folder, Some(name), OpenIn::NewTab, window, cx);
                }
            }
            OfferEvent::Restart => crate::restart(cx),
            OfferEvent::Closed(then) => {
                let had_keyboard = self.focused_pane(window, cx) == Some(Pane::Offer);
                self.drop_offer(cx);
                if had_keyboard {
                    self.focus_pane(Pane::Content, window, cx);
                }
                if let Some(text) = then {
                    self.status_bar
                        .update(cx, |bar, cx| bar.say_about_offer(text, cx));
                }
            }
        }
    }

    /// Whether the copy of Bex that has Win+E can be started, for the card if there is one.
    pub(crate) fn found_for_offer(&self, exe: &Path, dead: Option<Dead>, cx: &mut Context<Self>) {
        if let Some(offer) = &self.offer {
            offer.card.update(cx, |card, cx| card.found(exe, dead, cx));
        }
    }

    /// Takes the card away. Whoever does that sees to the keyboard: when it was in the card, `on_focus_lost` of the
    /// window brings it to the list.
    pub(crate) fn drop_offer(&mut self, cx: &mut Context<Self>) {
        self.waiting_offer.take_if(|case| !case.is_update());
        if self.offer.take().is_some() {
            cx.notify();
        }
    }

    /// The same for a card about Win+E only.
    pub(crate) fn drop_win_e_offer(&mut self, cx: &mut Context<Self>) {
        let is_update = |offer: &Offer| offer.card.read(cx).is_update();
        if !self.offer.as_ref().is_some_and(is_update) {
            self.drop_offer(cx);
        }
    }

    /// Says something in the status bar for a moment.
    pub(crate) fn say(&mut self, text: &'static str, cx: &mut Context<Self>) {
        (self.status_bar).update(cx, |bar, cx| bar.say_about_offer(text, cx));
    }

    /// The person goes on after a yes. What is on the screen changes anyway, so the card goes with it.
    fn leave_offer(&mut self, cx: &mut Context<Self>) {
        let Some((tab, place)) = self
            .offer
            .as_ref()
            .and_then(|offer| offer.answered_at.as_ref())
        else {
            return;
        };
        let is_there = self
            .active_tab()
            .is_some_and(|now| now.entity_id() == *tab && now.location(cx) == *place);
        if !is_there {
            self.drop_offer(cx);
        }
    }

    /// Finds out how high the card is in this window, and whether it has a place.
    fn fit_offer(&mut self, fit: Fit, window: &Window, cx: &mut Context<Self>) -> Pixels {
        let has_place = self.leaves_preview(cx);
        let layout = ShellLayout::get(cx);
        let size = window.viewport_size();
        let nav = if fit.nav_pane {
            layout.nav_width
        } else {
            Pixels::ZERO
        };
        let room = size.height - self.top_height(cx) - cx.theme().sizes.statusbar_height;
        let Some(offer) = &mut self.offer else {
            return Pixels::ZERO;
        };
        let width = size.width - layout.side_width() - nav;
        let height = offer
            .card
            .update(cx, |card, cx| card.fit(width, window, cx));
        let is_shown = has_place && room - height >= ROOM_FOR_LIST;
        if !is_shown && offer.height > px(0.) {
            offer.card.update(cx, |card, _| card.has_arrived());
        }
        offer.height = if is_shown { height } else { Pixels::ZERO };
        offer.height
    }

    /// Knows whether a mouse button is down, for the card that must not come under it. Dragging files out of the window
    /// ends without a release, so moving without a button counts as one.
    fn follow_buttons(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let set = move |is_pressed: bool, cx: &mut App| {
                    this.update(cx, |workbench, cx| {
                        let was = std::mem::replace(&mut workbench.is_pressed, is_pressed);
                        if was && !is_pressed && workbench.waiting_offer.is_some() {
                            cx.notify();
                        }
                    })
                    .ok();
                };
                let (down, up, over) = (set.clone(), set.clone(), set);
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        down(true, cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        up(false, cx);
                    }
                });
                window.on_mouse_event(move |moved: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && moved.pressed_button.is_none() {
                        over(false, cx);
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    // Drawing

    /// Makes the view of the preview pane when it is first shown. It may look at the window it is for, so this waits until
    /// the window is not being drawn.
    fn make_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.is_some() || self.making_preview {
            return;
        }
        let Some(create) = Registry::get(cx).preview.clone() else {
            return;
        };
        self.making_preview = true;
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(this) = this.upgrade() else {
                return;
            };
            let preview = create(&this, window, cx);
            this.update(cx, |workbench, cx| {
                workbench.preview = Some(preview);
                cx.notify();
            });
        });
    }

    fn render_preview(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.make_preview(window, cx);
        let theme = cx.theme();
        let name = match &self.preview {
            Some(preview) => (preview.name)(cx),
            None => "Preview".into(),
        };
        let slot = div()
            .control("preview", Role::Region, name)
            .track_focus(&self.preview_focus)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .flex_none()
            .h_full()
            .w(width)
            .border_l_1()
            .border_color(theme.colors.divider_stroke_color_default);
        match &self.preview {
            Some(preview) => {
                let fill = StyleRefinement::default().size_full();
                slot.child(preview.view.clone().cached(fill))
            }
            None if self.making_preview => slot,
            // A real preview shows by itself where the keyboard is. This text has nothing to show it with.
            None => slot
                .focus_ring(&theme)
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.colors.text_fill_color_secondary)
                .child("Select a file to preview it."),
        }
    }

    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let layout = ShellLayout::get(cx);
        let fit = self.fit(window, cx);
        let offer_height = self.fit_offer(fit, window, cx);
        let offer = (self.offer.as_ref())
            .filter(|_| offer_height > px(0.))
            .map(|offer| offer.card.clone());
        let fills_window = self.active_tab().is_some_and(|tab| tab.fills_window(cx));
        let fill = || StyleRefinement::default().size_full();
        let tab = self.active_tab().map(|tab| tab.view());
        let preview = fit.preview.map(|width| {
            (
                width,
                self.render_preview(width, window, cx).into_any_element(),
            )
        });
        let half = window.viewport_size().width / 2.;

        let content = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .when(!fills_window, |content| {
                content
                    .bg(colors.surface_content)
                    .border_t_1()
                    .border_color(colors.card_stroke_color_default)
            })
            // The card has a line of its own there.
            .when(!fills_window && offer.is_none(), |content| {
                content.border_b_1()
            })
            .when(fit.nav_pane, |content| {
                content
                    .border_l_1()
                    .rounded_tl(metrics::OVERLAY_CORNER_RADIUS)
            })
            .child(
                div()
                    .track_focus(&self.content_focus)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(tab.map(|view| view.cached(fill()))),
            );

        let splitter = |left: Option<Pixels>, right: Option<Pixels>, splitter: Splitter| {
            div()
                .absolute()
                .top_0()
                // The preview pane ends above the card.
                .bottom(if right.is_some() {
                    offer_height
                } else {
                    Pixels::ZERO
                })
                .when_some(left, |zone, left| {
                    zone.left(left - metrics::RESIZE_ZONE / 2.)
                })
                .when_some(right, |zone, right| {
                    zone.right(right - metrics::RESIZE_ZONE / 2.)
                })
                .child(splitter)
        };

        // Everything below the navigation row is opaque, as in File Explorer. Names are read here all day, and the
        // wallpaper must not tint them.
        let below = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .bg(colors.surface_chrome)
            .when(self.has_command_bar(cx), |body| {
                body.child(
                    div()
                        .flex_none()
                        .w_full()
                        .h(metrics::COMMANDBAR_HEIGHT)
                        .child(self.command_bar.clone().cached(fill())),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .when(fit.nav_pane, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .h_full()
                                .w(layout.nav_width)
                                .child(self.navigation_pane.clone().cached(fill())),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(match preview {
                                Some((_, preview)) => content.child(preview),
                                None => content,
                            })
                            .children(offer.map(|card| {
                                div().flex_none().w_full().h(offer_height).child(card)
                            })),
                    )
                    .when(fit.nav_pane, |row| {
                        row.child(splitter(
                            Some(layout.nav_width),
                            None,
                            Splitter::new(
                                "nav.splitter",
                                "Resize navigation pane",
                                layout.nav_width,
                                metrics::NAVPANE_MIN_WIDTH,
                                metrics::NAVPANE_MAX_WIDTH,
                            )
                            .track_focus(&self.nav_splitter)
                            .on_resize(|width, _, cx| {
                                ShellLayout::update(cx, |layout| layout.nav_width = width);
                            })
                            .on_reset(|_, cx| {
                                ShellLayout::update(cx, |layout| {
                                    layout.nav_width = metrics::NAVPANE_WIDTH;
                                });
                            }),
                        ))
                    })
                    .when_some(fit.preview, |row, width| {
                        row.child(splitter(
                            None,
                            Some(width),
                            Splitter::new(
                                "preview.splitter",
                                "Resize preview pane",
                                width,
                                metrics::PREVIEW_MIN_WIDTH,
                                half,
                            )
                            .pane_after()
                            .track_focus(&self.preview_splitter)
                            .on_resize(|width, _, cx| {
                                ShellLayout::update(cx, |layout| layout.preview_width = width);
                            })
                            .on_reset(|_, cx| {
                                ShellLayout::update(cx, |layout| {
                                    layout.preview_width = metrics::PREVIEW_WIDTH;
                                });
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(theme.sizes.statusbar_height)
                    .child(self.status_bar.clone().cached(fill())),
            );

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(metrics::NAVROW_HEIGHT)
                    .bg(colors.layer_on_mica_base_alt_fill_color_default)
                    .child(self.navigation_row.clone().cached(fill())),
            )
            .child(below)
    }

    /// Every action the window itself answers, on the element around all panes.
    fn with_actions(&self, element: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let element = element
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                this.open_default_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                this.close_tab(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReopenTab, window, cx| {
                this.reopen_closed_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.activate_tab((this.active + 1) % this.tabs.len().max(1), window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                let count = this.tabs.len().max(1);
                this.activate_tab((this.active + count - 1) % count, window, cx);
            }))
            .on_action(cx.listener(|this, _: &LastTab, window, cx| {
                this.activate_tab(this.tabs.len().saturating_sub(1), window, cx);
            }))
            .on_action(cx.listener(|this, action: &ActivateTab, window, cx| {
                this.activate_tab(action.index, window, cx);
            }))
            .on_action(cx.listener(|_, _: &ToggleSideTabs, _, cx| {
                ShellLayout::update(cx, |layout| layout.side_tabs = !layout.side_tabs);
            }))
            .on_action(cx.listener(|_, _: &ToggleTabsCollapsed, _, cx| {
                ShellLayout::update(cx, |layout| {
                    layout.tabs_collapsed = !layout.tabs_collapsed;
                });
            }))
            .on_action(cx.listener(|this, _: &NewWindow, window, cx| {
                this.new_window_here(window, cx);
            }))
            .on_action(cx.listener(|_, _: &ToggleFullScreen, window, _| {
                window.toggle_fullscreen();
            }))
            .on_action(cx.listener(|this, _: &FocusNextPane, window, cx| {
                this.cycle_pane(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPreviousPane, window, cx| {
                this.cycle_pane(false, window, cx);
            }));
        let element = element
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &EditAddress, window, cx| {
                let row = this.navigation_row.clone();
                window.defer(cx, move |window, cx| {
                    row.update(cx, |row, cx| row.edit_address(window, cx));
                });
            }))
            .on_action(cx.listener(|this, _: &ShowRecentLocations, window, cx| {
                let row = this.navigation_row.clone();
                window.defer(cx, move |window, cx| {
                    row.update(cx, |row, cx| row.show_recent_locations(window, cx));
                });
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let row = this.navigation_row.clone();
                window.defer(cx, move |window, cx| {
                    row.update(cx, |row, cx| row.focus_search(window, cx));
                });
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, window, cx| {
                let has_room = ShellLayout::get(cx).has_room_for_preview(window);
                if has_room && this.leaves_preview(cx) {
                    ShellLayout::update(cx, |layout| layout.preview = !layout.preview);
                } else if let Some(quick_look) = Command::find("files.quick_look", cx) {
                    // Switching the pane on would change nothing here and surprise in the next wide window.
                    Self::run(quick_look.action(), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| {
                this.navigate(NavigateTo::Back, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| {
                this.navigate(NavigateTo::Forward, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoUp, window, cx| {
                this.navigate(NavigateTo::Up, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Refresh, window, cx| {
                this.navigate(NavigateTo::Refresh, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealInNavPane, window, cx| {
                if this.is_shown(Pane::Navigation, window, cx) {
                    let pane = this.navigation_pane.clone();
                    window.defer(cx, move |window, cx| {
                        pane.update(cx, |pane, cx| pane.reveal_current(window, cx));
                    });
                } else {
                    this.toggle_nav_flyout(window, cx);
                }
            }));
        let weak = cx.weak_entity();
        let registry = Registry::get(cx);
        let element = registry
            .actions
            .iter()
            .fold(element, |element, add| add(element, weak.clone()));
        registry
            .guards
            .iter()
            .fold(element, |element, (_, guard)| guard(element, weak.clone()))
    }

    /// Whether Mica is behind the window. Asks Windows for it, or to stop drawing it, when that has changed.
    fn follow_mica(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mica = crate::window::mica(cx);
        if mica != self.on_mica {
            self.on_mica = mica;
            if mica {
                window.set_background_appearance(crate::window::background(true));
            } else {
                // First the frame that is painted all over, or the person would see through the window until it is there.
                cx.on_next_frame(window, |this, window, _| {
                    window.set_background_appearance(crate::window::background(this.on_mica));
                });
            }
        }
        mica
    }

    /// Mica is behind this window. Otherwise it is painted all over.
    pub(crate) fn on_mica(&self) -> bool {
        self.on_mica
    }

    /// A program that changes the frames of other windows can take the Mica away, and nobody is told.
    fn check_mica(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_mica && !bex_platform::keeps_mica(crate::window::owner(window)) {
            log::warn!("something took the Mica of a window away: all are solid from now on");
            crate::window::mica_was_taken(cx);
        }
    }

    /// Ctrl+N: another window at this location.
    fn new_window_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active_tab().and_then(|tab| tab.to_request(cx));
        Self::open_beside(tab, window, cx);
    }

    /// Opens another window, one step further, so that both can be seen.
    fn open_beside(tab: Option<TabRequest>, window: &mut Window, cx: &mut App) {
        let bounds = crate::window::beside(window.window_bounds(), cx);
        crate::window::open_and_forget(
            WindowRequest {
                tabs: tab.into_iter().collect(),
                active: 0,
                bounds,
            },
            cx,
        );
    }
}

/// The questions of other crates, in their order.
fn guard_steps(cx: &App) -> impl Iterator<Item = CloseStep> + use<> {
    (0..Registry::get(cx).close_guards.len()).map(CloseStep::Guard)
}

/// What a new tab shows, as Settings say. `current` is where the tab in front is.
pub(crate) fn default_tab(current: Option<&Location>, cx: &App) -> Option<TabRequest> {
    let new_tab = &AppSettings::get(cx).new_tab;
    if *new_tab != bex_settings::NewTab::Home {
        let location = new_tab.location(current.unwrap_or(&Location::Home));
        if location != Location::Home
            && let Some(request) = TabRequest::for_location(&location, cx)
        {
            return Some(request);
        }
    }
    let registry = Registry::get(cx);
    registry
        .default_tab
        .clone()
        .or_else(|| Some(TabRequest::new(registry.tab_kinds.first()?.id)))
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mica = self.follow_mica(window, cx);
        let layout = ShellLayout::get(cx);
        let fill = || StyleRefinement::default().size_full();
        let body = self.render_body(window, cx).into_any_element();
        let strip = self.tab_strip.clone().cached(fill());

        let main = div()
            .key_context(context::WORKBENCH)
            .size_full()
            .flex()
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.navigate(NavigateTo::Back, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.navigate(NavigateTo::Forward, window, cx)),
            );
        let main = self.with_actions(main, cx);
        let asks = self
            .offer
            .as_ref()
            .filter(|offer| offer.height > px(0.) && offer.card.read(cx).offers_switch());
        let main = main.when_some(asks.map(|offer| offer.card.clone()), |main, card| {
            main.on_action(move |_: &AcceptOffer, window, cx| {
                card.update(cx, |card, cx| card.turn_on(window, cx));
            })
        });
        if self.waiting_offer.is_some() {
            let this = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                this.update(cx, |workbench, cx| {
                    workbench.show_waiting_offer(window, cx);
                })
                .ok();
            });
        }
        let main = if layout.side_tabs {
            let width = layout.side_width();
            main.relative()
                .child(div().flex_none().h_full().w(width).child(strip))
                .child(body)
                .when(!layout.tabs_collapsed, |main| {
                    main.child(
                        div()
                            .absolute()
                            .top(metrics::NAVROW_HEIGHT)
                            .bottom_0()
                            .left(width - metrics::RESIZE_ZONE / 2.)
                            .child(
                                Splitter::new(
                                    "tabs.splitter",
                                    "Resize tabs",
                                    width,
                                    metrics::TABSTRIP_MIN_WIDTH,
                                    metrics::TABSTRIP_MAX_WIDTH,
                                )
                                .track_focus(&self.tabs_splitter)
                                .on_resize(|width, _, cx| {
                                    ShellLayout::update(cx, |layout| layout.tabs_width = width);
                                })
                                .on_reset(|_, cx| {
                                    ShellLayout::update(cx, |layout| {
                                        layout.tabs_width = metrics::TABSTRIP_WIDTH;
                                    });
                                }),
                            ),
                    )
                })
        } else {
            main.flex_col()
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .h(metrics::TITLEBAR_HEIGHT)
                        .child(strip),
                )
                .child(body)
        };

        div()
            .size_full()
            .relative()
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_primary)
            // Nothing is behind the window without Mica, not even black: the person would see what is below it.
            .when(!mica, |root| {
                root.bg(theme.colors.solid_background_fill_color_base_alt)
            })
            // For a card most people see once, the mouse isn't followed for as long as Bex runs.
            .children(
                (self.waiting_offer.is_some() || offer::can_come(&cx.weak_entity(), cx))
                    .then(|| Self::follow_buttons(cx)),
            )
            .child(main)
            .child(self.overlays.clone())
            // Above the overlays: a window can be minimized and closed whatever is open in it.
            .when(!window.is_fullscreen(), |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .child(self.caption.clone()),
                )
            })
            // Windows resizes the window by its top edge, over whatever is drawn there, and keeps the end of that press for
            // itself. A button below it would stay pressed until the next click, so nothing below gets the press.
            .when(!window.is_fullscreen() && !window.is_maximized(), |root| {
                root.child(
                    div()
                        .occlude()
                        .window_control_area(WindowControlArea::Drag)
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(metrics::RESIZE_ZONE),
                )
            })
            .child(self.tooltip.clone())
    }
}
