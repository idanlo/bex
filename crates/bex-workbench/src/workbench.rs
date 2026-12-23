//! [`Workbench`]: one window, its tabs, and where the keyboard is.

use std::collections::{HashMap, VecDeque};

use bex_ui::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, Splitter, Theme, TooltipLayer, TypeExt as _,
    metrics,
};
use gpui::{
    Action, AnyView, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Global, InteractiveElement as _, IntoElement, MouseButton, NavigationDirection,
    ParentElement as _, Pixels, Render, Role, SharedString, StyleRefinement, Styled as _,
    Subscription, WeakEntity, Window, WindowId, div, prelude::FluentBuilder as _, px,
};

use crate::{
    CloseDecision, CommandScope, Dialog, DialogAnswer, NavigateTo, OverlayId, OverlayStack,
    ShellLayout, TabEvent, TabHandle, TabRequest, WindowRequest,
    actions::*,
    caption::CaptionButtons,
    command_bar::CommandBar,
    context,
    navigation_pane::{NavFlyout, NavigationPane, OpenIn},
    navigation_row::NavigationRow,
    registry::Registry,
    show_dialog,
    status_bar::StatusBar,
    tab_strip::TabStrip,
};

/// How many closed tabs can be opened again.
const CLOSED_TABS_KEPT: usize = 20;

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

/// The parts of the window that F6 goes through, in that order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    /// What the current tab shows.
    Content,
    /// The preview pane.
    Preview,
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
    pub const ORDER: [Self; 6] = [
        Self::Content,
        Self::Preview,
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

/// One window.
///
/// Get the one of a window with [`Workbench::of`]. Everything that changes tabs can be called at any time, also from
/// inside a tab: the call returns at once and the change happens right after the current event is handled.
pub struct Workbench {
    tabs: Vec<Tab>,
    active: usize,
    /// How many tabs were opened next to the current one since it came to the front.
    opened_after_active: usize,
    closed: VecDeque<TabRequest>,
    /// Tabs whose question was answered with "close" while the window is closing.
    may_close: Vec<EntityId>,
    title: SharedString,

    content_focus: FocusHandle,
    preview_focus: FocusHandle,
    pub(crate) tab_strip: Entity<TabStrip>,
    navigation_row: Entity<NavigationRow>,
    command_bar: Entity<CommandBar>,
    navigation_pane: Entity<NavigationPane>,
    status_bar: Entity<StatusBar>,
    caption: Entity<CaptionButtons>,
    preview: Option<(AnyView, FocusHandle)>,
    nav_splitter: FocusHandle,
    tabs_splitter: FocusHandle,
    preview_splitter: FocusHandle,
    overlays: Entity<OverlayStack>,
    tooltip: Entity<TooltipLayer>,
    nav_flyout: Option<OverlayId>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WorkbenchEvent> for Workbench {}

#[derive(Default)]
struct Windows {
    by_window: HashMap<WindowId, WeakEntity<Workbench>>,
}
impl Global for Windows {}

impl Workbench {
    /// Builds the contents of a window. [`crate::open_window`] does this.
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.entity();
        cx.default_global::<Windows>()
            .by_window
            .insert(window.window_handle().window_id(), this.downgrade());

        let content_focus = cx.focus_handle();
        let subscriptions = vec![
            cx.observe_global_in::<ShellLayout>(window, |_, _, cx| cx.notify()),
            // Windows went from light to dark or back.
            cx.observe_window_appearance(window, |_, _, cx| Theme::appearance_changed(cx)),
            // The tab decides which of its parts gets the keyboard; the area around it never keeps it.
            cx.on_focus(&content_focus, window, |workbench, window, cx| {
                workbench.focus_pane(Pane::Content, window, cx);
            }),
            // What had the keyboard is gone. Without this no key would do anything.
            cx.on_focus_lost(window, |workbench, window, cx| {
                workbench.focus_pane(Pane::Content, window, cx);
            }),
        ];
        let weak = this.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.upgrade()
                .is_none_or(|this| Self::may_close_window(&this, window, cx))
        });

        Self {
            tabs: Vec::new(),
            active: 0,
            opened_after_active: 0,
            closed: VecDeque::new(),
            may_close: Vec::new(),
            title: SharedString::default(),
            tab_strip: cx.new(|cx| TabStrip::new(&this, window, cx)),
            navigation_row: cx.new(|cx| NavigationRow::new(&this, window, cx)),
            command_bar: cx.new(|cx| CommandBar::new(&this, window, cx)),
            navigation_pane: cx.new(|cx| NavigationPane::new(&this, cx)),
            status_bar: cx.new(|cx| StatusBar::new(&this, window, cx)),
            caption: cx.new(|cx| CaptionButtons::new(window, cx)),
            preview: None,
            nav_splitter: cx.focus_handle().tab_index(0).tab_stop(true),
            tabs_splitter: cx.focus_handle().tab_index(0).tab_stop(true),
            preview_splitter: cx.focus_handle().tab_index(0).tab_stop(true),
            overlays: OverlayStack::of(window, cx),
            tooltip: TooltipLayer::of(window, cx),
            nav_flyout: None,
            content_focus,
            preview_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// The workbench of a window. `None` for windows that have none, such as the control gallery.
    pub fn of(window: &Window, cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<Windows>()?
            .by_window
            .get(&window.window_handle().window_id())?
            .upgrade()
    }

    /// The workbenches of all open windows.
    pub fn all(cx: &App) -> Vec<Entity<Self>> {
        cx.try_global::<Windows>()
            .map(|windows| {
                windows
                    .by_window
                    .values()
                    .filter_map(WeakEntity::upgrade)
                    .collect()
            })
            .unwrap_or_default()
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
                let focused = window
                    .focused(cx)
                    .filter(|_| workbench.content_focus.contains_focused(window, cx));
                focused.or_else(|| workbench.active_tab().map(|tab| tab.focus_handle(cx)))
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
    pub fn command_scope(&self) -> CommandScope {
        CommandScope {
            tab: self.active_tab().map(TabHandle::boxed_clone),
        }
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

    /// Whether [`Workbench::reopen_closed_tab`] has something to open.
    pub fn has_closed_tabs(&self) -> bool {
        !self.closed.is_empty()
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
            if let Some(tab) = request_for(tab, cx) {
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
                Self::show_tab(&this, index, None, window, cx);
            }
        });
    }

    /// Fills a new window. The tabs are all there at once, and only the one in front is told to load.
    pub(crate) fn restore_tabs(
        &mut self,
        requests: Vec<TabRequest>,
        active: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let mut front = 0;
            for (index, request) in requests.iter().enumerate() {
                // A tab whose crate is gone or whose state is damaged is left out.
                let Some(handle) = Self::create_tab(&this, request, window, cx) else {
                    continue;
                };
                let place = Self::insert_tab(&this, handle, TabPosition::End, window, cx);
                if index <= active {
                    front = place.unwrap_or(front);
                }
            }
            let Some(this) = this.upgrade() else {
                return;
            };
            if this.read(cx).tabs.is_empty() {
                this.update(cx, |workbench, cx| workbench.open_default_tab(window, cx));
            } else {
                Self::show_tab(&this, front, None, window, cx);
            }
        });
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
        (kind.create)(request.state.as_ref(), this.clone(), window, cx)
            .inspect_err(|error| log::error!("could not open a {:?} tab: {error:#}", request.kind))
            .ok()
    }

    /// Opens the tab that Settings say a new tab shows: Home, unless changed.
    pub fn open_default_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match default_tab(cx) {
            Some(request) => self.open_tab(request, TabPosition::End, true, window, cx),
            None => log::error!("no crate registered a tab kind, so there is nothing to open"),
        }
    }

    /// Goes to a place: in the current tab when it is of the same kind and can go there, and in a new tab otherwise.
    ///
    /// This is what a click on a navigation pane item, a recent place or a drive on Home does. With [`OpenIn::NewTab`]
    /// it always opens a tab, in the background.
    pub fn open(
        &mut self,
        request: TabRequest,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if open_in == OpenIn::NewTab {
            self.open_tab(request, TabPosition::AfterCurrent, false, window, cx);
            return;
        }
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(this) = this.upgrade() else {
                return;
            };
            let tab = this.read(cx).active_tab().map(TabHandle::boxed_clone);
            let went = tab.is_some_and(|tab| {
                tab.kind(cx) == request.kind.as_ref()
                    && tab.open_here(request.state.as_ref(), window, cx)
            });
            if !went {
                this.update(cx, |workbench, cx| {
                    workbench.open_tab(request, TabPosition::AfterCurrent, true, window, cx);
                });
            }
        });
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

    /// Brings a tab to the front. Its keyboard focus comes back with it, unless the keyboard is in the tab strip.
    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window.defer(cx, move |window, cx| {
            let previous = this.read(cx).active;
            if index != previous && index < this.read(cx).tabs.len() {
                Self::show_tab(&this, index, Some(previous), window, cx);
            }
        });
    }

    /// Makes `index` the current tab. `previous` is the one that was in front and still exists.
    ///
    /// No entity is borrowed while the tabs hear about it, so they can use the workbench freely.
    fn show_tab(
        this: &Entity<Self>,
        index: usize,
        previous: Option<usize>,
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
        }
        let Some(new) = new else {
            return;
        };
        new.set_active(true, window, cx);
        this.update(cx, |workbench, cx| {
            workbench.update_title(window, cx);
            let strip = workbench.tab_strip.read(cx).focus_handle.clone();
            if !strip.contains_focused(window, cx) {
                workbench.focus_pane(Pane::Content, window, cx);
            }
        });
    }

    /// Closes a tab, after asking when it is busy. Closing the last one closes the window.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let tab = tab.handle.boxed_clone();
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let id = tab.entity_id();
            match tab.before_close(window, cx) {
                CloseDecision::Close => Self::remove_tab(&this, id, window, cx),
                CloseDecision::Ask {
                    title,
                    message,
                    confirm,
                } => {
                    let dialog = Dialog::new("closetab", title, confirm)
                        .message(message)
                        .on_answer(move |answer, window, cx| {
                            if answer == DialogAnswer::Primary {
                                Self::remove_tab(&this, id, window, cx);
                            }
                        });
                    show_dialog(dialog, window, cx);
                }
            }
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
        let request = request_for(&*this.read(cx).tabs[index].handle, cx);
        let (was_active, next) = this.update(cx, |workbench, cx| {
            workbench.tabs.remove(index);
            if let Some(request) = request {
                workbench.closed.push_back(request);
                if workbench.closed.len() > CLOSED_TABS_KEPT {
                    workbench.closed.pop_front();
                }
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
        if this.read(cx).tabs.is_empty() {
            window.remove_window();
        } else if was_active {
            this.update(cx, |workbench, _| workbench.active = next);
            Self::show_tab(&this, next, None, window, cx);
        } else {
            // Another tab with the same name may be gone, so this one's title may be shorter now.
            this.update(cx, |workbench, cx| workbench.update_title(window, cx));
        }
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

    /// Opens the tab that was closed last.
    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(request) = self.closed.pop_back() {
            self.open_tab(request, TabPosition::End, true, window, cx);
        }
    }

    /// Opens a copy of a tab right after the current one.
    pub fn duplicate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(index)
            && let Some(request) = request_for(&*tab.handle, cx)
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
                NavigateTo::Crumb { .. } | NavigateTo::Text(_) => true,
            };
            if possible {
                tab.navigate(to, window, cx);
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn navigation_row_id(&self) -> EntityId {
        self.navigation_row.entity_id()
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
                    Self::remove_tab(&this, id, window, cx);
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

    /// Closes the window the way its close button does: busy tabs are asked first.
    pub fn close_window(window: &mut Window, cx: &mut App) {
        let may_close =
            Self::of(window, cx).is_none_or(|this| Self::may_close_window(&this, window, cx));
        if may_close {
            window.remove_window();
        }
    }

    /// Windows asks before it closes the window. Every busy tab gets to ask its question first.
    fn may_close_window(this: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let tabs: Vec<_> = this.read(cx).tabs().map(TabHandle::boxed_clone).collect();
        for (index, tab) in tabs.iter().enumerate() {
            let id = tab.entity_id();
            if this.read(cx).may_close.contains(&id) {
                continue;
            }
            let CloseDecision::Ask {
                title,
                message,
                confirm,
            } = tab.before_close(window, cx)
            else {
                continue;
            };
            this.update(cx, |workbench, cx| {
                workbench.activate_tab(index, window, cx)
            });
            let this = this.clone();
            let dialog = Dialog::new("closetab", title, confirm)
                .message(message)
                .on_answer(move |answer, window, cx| {
                    if answer != DialogAnswer::Primary {
                        this.update(cx, |workbench, _| workbench.may_close.clear());
                        return;
                    }
                    this.update(cx, |workbench, _| workbench.may_close.push(id));
                    if Self::may_close_window(&this, window, cx) {
                        window.remove_window();
                    }
                });
            // Not from inside the question that Windows is asking.
            window.defer(cx, move |window, cx| {
                show_dialog(dialog, window, cx);
            });
            return false;
        }
        true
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
            Pane::Tabs => self.tab_strip.read(cx).focus_handle.clone(),
            Pane::Address => self.navigation_row.read(cx).focus_handle.clone(),
            Pane::Commands => self.command_bar.read(cx).focus_handle.clone(),
            Pane::Navigation => self.navigation_pane.read(cx).focus_handle.clone(),
        }
    }

    fn is_shown(&self, pane: Pane, window: &Window, cx: &App) -> bool {
        let fit = ShellLayout::get(cx).fit(window);
        match pane {
            Pane::Content | Pane::Tabs | Pane::Address => true,
            Pane::Preview => fit.preview.is_some(),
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
                        window.focus(&target, cx);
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
                        .map_or(&workbench.preview_focus, |(_, handle)| handle)
                        .clone();
                    window.focus(&handle, cx);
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
                window.viewport_size().height - top - metrics::STATUSBAR_HEIGHT,
            ),
        };
        let pane = self.navigation_pane.clone();
        window.defer(cx, move |window, cx| {
            let flyout = cx.new(|cx| NavFlyout::new(pane.clone(), cx));
            let id = crate::show_overlay(
                flyout,
                crate::OverlayOptions::flyout(
                    crate::Placement::Fixed(bounds),
                    crate::OverlayMotion::None,
                ),
                window,
                cx,
            );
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

    fn has_command_bar(&self, cx: &App) -> bool {
        self.active_tab()
            .is_some_and(|tab| !tab.command_bar(cx).is_empty())
    }

    // Drawing

    /// The view of the preview pane, made when it is first shown.
    fn preview_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyView> {
        if self.preview.is_none()
            && let Some(create) = Registry::get(cx).preview.clone()
        {
            self.preview = Some(create(cx.weak_entity(), window, cx));
        }
        self.preview.as_ref().map(|(view, _)| view.clone())
    }

    fn render_preview(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let view = self.preview_view(window, cx);
        div()
            .control("preview", Role::Region, "Preview")
            .track_focus(&self.preview_focus)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .flex_none()
            .h_full()
            .w(width)
            .border_l_1()
            .border_color(theme.colors.divider_stroke_color_default)
            .map(|slot| match view {
                Some(view) => slot.child(view.cached(StyleRefinement::default().size_full())),
                // A real preview shows by itself where the keyboard is. This text has nothing to show it with.
                None => slot
                    .focus_ring(&theme)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child("Select a file to preview it."),
            })
    }

    fn render_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let layout = ShellLayout::get(cx);
        let fit = layout.fit(window);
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
            .min_w_0()
            .h_full()
            .flex()
            // Opaque, as in File Explorer: names are read here all day, and the wallpaper must not tint them. This is
            // the colour `layer-fill-color-default` gives on Windows 11's own grey instead of on Mica.
            .bg(colors.solid_background_fill_color_tertiary)
            .border_t_1()
            .border_b_1()
            .border_color(colors.card_stroke_color_default)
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
                .h_full()
                .when_some(left, |zone, left| {
                    zone.left(left - metrics::RESIZE_ZONE / 2.)
                })
                .when_some(right, |zone, right| {
                    zone.right(right - metrics::RESIZE_ZONE / 2.)
                })
                .child(splitter)
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(colors.layer_on_mica_base_alt_fill_color_default)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(metrics::NAVROW_HEIGHT)
                    .child(self.navigation_row.clone().cached(fill())),
            )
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
                    .child(match preview {
                        Some((_, preview)) => content.child(preview),
                        None => content,
                    })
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
                    .h(metrics::STATUSBAR_HEIGHT)
                    .child(self.status_bar.clone().cached(fill())),
            )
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
            // Until the address can be edited, its keys lead to the breadcrumbs.
            .on_action(cx.listener(|this, _: &EditAddress, window, cx| {
                this.focus_pane(Pane::Address, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowRecentLocations, window, cx| {
                let row = this.navigation_row.clone();
                window.defer(cx, move |window, cx| {
                    row.update(cx, |row, cx| row.show_recent_locations(true, window, cx));
                });
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let row = this.navigation_row.clone();
                window.defer(cx, move |window, cx| {
                    row.update(cx, |row, cx| row.focus_search(window, cx));
                });
            }))
            .on_action(cx.listener(|_, _: &TogglePreview, _, cx| {
                ShellLayout::update(cx, |layout| layout.preview = !layout.preview);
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
        Registry::get(cx)
            .actions
            .clone()
            .iter()
            .fold(element, |element, add| add(element, weak.clone()))
    }

    /// Ctrl+N: another window at this location.
    fn new_window_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active_tab().and_then(|tab| request_for(tab, cx));
        let bounds = window.window_bounds();
        // One step down and to the right, as Windows places a second window, so that both can be seen.
        let bounds = match bounds {
            gpui::WindowBounds::Windowed(mut bounds) => {
                bounds.origin += gpui::point(px(26.), px(26.));
                Some(gpui::WindowBounds::Windowed(bounds))
            }
            _ => None,
        };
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

/// The tab as something that can be opened again.
fn request_for(tab: &dyn TabHandle, cx: &App) -> Option<TabRequest> {
    Some(TabRequest::with_state(tab.kind(cx), tab.save_state(cx)?))
}

/// What a new tab shows.
pub(crate) fn default_tab(cx: &App) -> Option<TabRequest> {
    let registry = Registry::get(cx);
    registry
        .default_tab
        .clone()
        .or_else(|| Some(TabRequest::new(registry.tab_kinds.first()?.id)))
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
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
            // Mica is behind the window when Windows draws it. Without transparency effects it does not.
            .when(!theme.system.transparency, |root| {
                root.bg(theme.colors.solid_background_fill_color_base_alt)
            })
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
            .child(self.tooltip.clone())
    }
}
