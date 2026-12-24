//! Back, Forward, Up, Refresh, the address and the search box.
//!
//! The address shows breadcrumbs until it is edited. Then a text field takes their place, with a list below it that never
//! takes the keyboard. What text means is up to the registered [`crate::AddressResolver`], and where it leads is up to
//! [`Workbench::open_location`].

use std::{ops::Range, time::Duration};

use bex_core::Location;
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FieldLook, FocusExt as _,
    Fonts, Icon, IconButton, IconName, IconSource, Label, Press, ProgressBar, Roving, TextField,
    TextFieldEvent, TypeExt as _, list_text_width, metrics,
};
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, ClipboardKind, Context, Div,
    Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, Pixels, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
    WindowControlArea, div, prelude::FluentBuilder as _, px,
};

use crate::{
    Address, Crumb, Destination, DropPart, MenuEntry, MenuItem, MenuItemKind, MenuOptions,
    NavigateTo, Navigation, OpenIn, OverlayId, OverlayMotion, OverlayOptions, OverlayStack, Pane,
    Placement, SearchScope, SearchStep, ShellLayout, Suggestion, TabEvent, TabHandle, TabRequest,
    actions::{
        ClearSearch, CompleteAddress, EditAddress, EnterResults, GoBack, GoForward, GoToAddress,
        GoToAddressInNewTab, GoUp, LeaveAddress, MoveDown, MoveFirst, MoveLast, MoveLeft,
        MoveRight, MoveUp, NextMatch, PreviousMatch, Refresh, ShowContextMenu, ShowRecentLocations,
    },
    address::{AddressList, ListContent, SuggestionChosen, bare, not_found},
    caption, context, keymap,
    overlay::OpenMenu,
    registry::{Registry, accept_drops},
    show_menu, show_overlay,
    workbench::{Workbench, WorkbenchEvent},
};

/// The buttons before the address, in order.
const BUTTONS: [&str; 4] = [
    "toolbar.back",
    "toolbar.forward",
    "toolbar.up",
    "toolbar.refresh",
];
/// Opens the navigation pane in a narrow window.
const NAV_BUTTON: &str = "toolbar.nav";
/// The button that holds the crumbs there is no room for.
const HIDDEN_CRUMBS: &str = "address.hidden";
const RECENT: &str = "address.recent";
const SCOPE: &str = "search.scope";
const SCOPE_NAME: &str = "Search options";

/// Padding on both sides of a crumb's name.
const CRUMB_PADDING: Pixels = px(6.);
/// The chevron between two crumbs.
const CHEVRON_WIDTH: Pixels = px(16.);
/// The location's icon and the space around it, plus the padding of the field.
const ADDRESS_HEAD: Pixels = px(34.);
/// The chevron at the end, plus the padding of the field.
const ADDRESS_TAIL: Pixels = px(30.);
/// What stays free beside the caption buttons when this row is the title bar, so that there is something to drag.
const DRAG_WIDTH: Pixels = px(32.);

/// How long Back and Forward are held down before they show where they lead.
const HOLD: Duration = Duration::from_millis(400);
/// Distance between the address and the list below it.
const LIST_GAP: Pixels = px(4.);
/// Distance between the address and the bar that moves while a server is slow.
const WAITING_GAP: Pixels = px(2.);
/// How long looking up an address may take before a bar says that it is going on. The moving bar of bex-ui keeps to the
/// same.
const BAR_DELAY: Duration = Duration::from_millis(300);

/// The view.
pub(crate) struct NavigationRow {
    workbench: WeakEntity<Workbench>,
    /// Around the row: the keyboard is "in the address bar" when it is in here.
    pub(crate) focus_handle: FocusHandle,
    toolbar: Roving,
    address: Roving,
    menu: OpenMenu,
    /// A crumb's menu that is still being read. Asking for another one drops it.
    loading: Option<Task<()>>,
    /// Back or Forward is held down.
    hold: Option<Task<()>>,
    /// Where Back and Forward were drawn.
    history_bounds: [BoundsProbe; 2],
    /// Where the address was drawn, for the list below it.
    address_bounds: BoundsProbe,
    /// Where the crumb with the keyboard was drawn, for its menu.
    crumb_bounds: BoundsProbe,
    /// The address is being edited.
    editing: Option<Editing>,
    pub(crate) search: Entity<TextField>,
    /// The chevron in the search box.
    scope: FocusHandle,
    /// In a window without room for the search box, it is in place of the address.
    search_open: bool,
    _subscriptions: [Subscription; 3],
}

/// The address while it is edited.
struct Editing {
    field: Entity<TextField>,
    /// What the field said when it was looked at last.
    text: SharedString,
    /// Somebody typed in it. Until then Tab leaves it, as it does every other field.
    is_edited: bool,
    list: Option<OpenList>,
    /// What could be meant, asked for after the last letter. `None` once everything has been answered.
    suggesting: Option<Task<()>>,
    /// Tab was pressed before the answer was there. It takes the first suggestion when it comes.
    takes_first: bool,
    /// Enter was pressed.
    going: Option<Going>,
    _field: Subscription,
}

/// A place that is being looked up, to go there.
struct Going {
    text: SharedString,
    open_in: OpenIn,
    /// Whether the waiting bar is drawn. A moving one hides itself for the first moment, a still one cannot.
    shows_bar: bool,
    _task: Task<()>,
    _bar: Option<Task<()>>,
}

/// The list below the address.
struct OpenList {
    overlay: OverlayId,
    view: Entity<AddressList>,
    _chosen: Subscription,
}

/// Which crumbs are drawn. The ones before the range are in a menu at the start.
fn visible_crumbs(widths: &[Pixels], available: Pixels) -> Range<usize> {
    let count = widths.len();
    let total: Pixels = widths.iter().copied().sum();
    if total <= available || count == 0 {
        return 0..count;
    }
    // The menu needs its own room. The last crumb always stays, however long it is: it is where the person is.
    let mut left = available - CHEVRON_WIDTH - CRUMB_PADDING;
    let mut first = count;
    for (index, width) in widths.iter().enumerate().rev() {
        left -= *width;
        if left < Pixels::ZERO && first < count {
            break;
        }
        first = index;
    }
    first..count
}

impl NavigationRow {
    pub(crate) fn new(
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextField::new("search", "Search", window, cx)
                .look(FieldLook::Bar)
                .search("Clear search")
                .occlude()
        });
        Self {
            workbench: workbench.downgrade(),
            focus_handle: cx.focus_handle(),
            toolbar: Roving::new(),
            address: Roving::new(),
            menu: OpenMenu::new(|row: &mut Self| &mut row.menu, window, cx),
            loading: None,
            hold: None,
            history_bounds: Default::default(),
            address_bounds: BoundsProbe::new(),
            crumb_bounds: BoundsProbe::new(),
            editing: None,
            scope: cx.focus_handle().tab_index(0).tab_stop(true),
            search_open: false,
            _subscriptions: [
                cx.subscribe_in(workbench, window, |row, _, event, window, cx| match event {
                    WorkbenchEvent::ActiveTabChanged => {
                        row.loading = None;
                        row.end_editing(window, cx);
                        row.sync_search(cx);
                        cx.notify();
                    }
                    // The icon before the address is the tab's.
                    WorkbenchEvent::ActiveTabUpdated(TabEvent::Search) => cx.notify(),
                    WorkbenchEvent::ActiveTabUpdated(TabEvent::Location | TabEvent::Title) => {
                        row.sync_search(cx);
                        cx.notify();
                    }
                    _ => {}
                }),
                cx.observe_global::<ShellLayout>(|_, cx| cx.notify()),
                cx.subscribe_in(&search, window, |row, _, event, window, cx| match event {
                    TextFieldEvent::Changed => row.search(window, cx),
                    TextFieldEvent::Blurred => {
                        if row.search_open && !OverlayStack::has_keyboard(window, cx) {
                            row.search_open = false;
                            cx.notify();
                        }
                    }
                }),
            ],
            search,
        }
    }

    /// F6: puts the keyboard on the current folder's crumb, or into the address while it is edited.
    pub(crate) fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editing) = &self.editing {
            window.focus(&editing.field.focus_handle(cx), cx);
            return;
        }
        let last = self
            .tab(cx)
            .and_then(|tab| tab.address(cx))
            .map_or(0, |address| address.crumbs.len().saturating_sub(1));
        self.address.set_current(&crumb_id(last));
        if !self.address.focus(window, cx) {
            self.toolbar.focus(window, cx);
        }
        cx.notify();
    }

    // Searching

    /// Puts the keyboard into the search box, with everything in it selected.
    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab(cx).and_then(|tab| tab.search_hint(cx)).is_none() {
            return;
        }
        self.search_open = true;
        self.search.update(cx, |search, cx| search.select_all(cx));
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    /// Makes the box say what the current tab says.
    fn sync_search(&mut self, cx: &mut Context<Self>) {
        let tab = self.tab(cx);
        let hint = tab.as_ref().and_then(|tab| tab.search_hint(cx));
        let text = tab.and_then(|tab| tab.search_text(cx)).unwrap_or_default();
        self.search.update(cx, |search, cx| {
            let name = hint.clone().unwrap_or_else(|| "Search".into());
            search.set_name(name.clone(), cx);
            search.set_placeholder(name, cx);
            search.set_disabled(hint.is_none(), cx);
            // The tab may leave out a space at the end, and the person may be about to type the next word.
            if search.text().trim() != text.trim() {
                search.set_text(text, cx);
            }
        });
    }

    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search.read(cx).text().clone();
        if let Some(tab) = self.tab(cx) {
            let query = (!text.trim().is_empty()).then_some(text.as_ref());
            tab.search(query, window, cx);
        }
    }

    /// The chevron in the box: where to search.
    fn open_scopes(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(cx) else {
            return;
        };
        let state = tab.search_state(cx);
        let entries = state.scopes.iter().map(|scope| {
            let (tab, scope) = (tab.boxed_clone(), *scope);
            MenuItem::new(format!("scope:{scope:?}").to_lowercase(), scope.name())
                .kind(MenuItemKind::Radio(scope == state.scope))
                .on_choose(move |window, cx| {
                    if tab.search_state(cx).scope != scope {
                        tab.set_search_scope(scope, window, cx);
                    }
                })
                .into()
        });
        let menu = show_menu(
            entries.collect(),
            MenuOptions {
                name: SCOPE_NAME.into(),
                placement: Placement::Below(press.bounds),
                by_keyboard: press.by_keyboard(),
            },
            window,
            cx,
        );
        self.menu.set(SCOPE, menu);
        cx.notify();
    }

    /// Whether the tab went to another match, so that the keyboard stays here.
    fn search_step(&self, step: SearchStep, window: &mut Window, cx: &mut App) -> bool {
        self.tab(cx)
            .is_some_and(|tab| tab.search_step(step, window, cx))
    }

    /// Esc in the box: the folder again, or back to it when nothing is searched for.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.read(cx).text().is_empty() {
            self.focus_content(window, cx);
            return;
        }
        self.search.update(cx, |search, cx| search.set_text("", cx));
        self.search(window, cx);
        self.focus_content(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn address_field(&self) -> Option<Entity<TextField>> {
        Some(self.editing.as_ref()?.field.clone())
    }

    fn focus_content(&self, window: &mut Window, cx: &mut App) {
        self.workbench
            .update(cx, |workbench, cx| {
                workbench.focus_pane(Pane::Content, window, cx);
            })
            .ok();
    }

    // Editing the address

    /// Puts a field with the whole path in place of the crumbs.
    pub(crate) fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editing) = &self.editing {
            editing.field.update(cx, |field, cx| field.select_all(cx));
            window.focus(&editing.field.focus_handle(cx), cx);
            return;
        }
        let text = self
            .tab(cx)
            .and_then(|tab| tab.address(cx))
            .map(|address| address.text)
            .unwrap_or_default();
        let field = cx.new(|cx| {
            TextField::new("address.edit", "Address", window, cx)
                .look(FieldLook::Bar)
                .with_text(text.clone())
                .occlude()
        });
        field.update(cx, |field, cx| field.select_all(cx));
        window.focus(&field.focus_handle(cx), cx);
        let events = cx.subscribe_in(&field, window, |row, _, event, window, cx| match event {
            TextFieldEvent::Changed => row.address_changed(window, cx),
            TextFieldEvent::Blurred => {
                if !OverlayStack::has_keyboard(window, cx) {
                    row.end_editing(window, cx);
                }
            }
        });
        self.editing = Some(Editing {
            field,
            text,
            is_edited: false,
            list: None,
            suggesting: None,
            takes_first: false,
            going: None,
            _field: events,
        });
        cx.notify();
    }

    /// Shows the crumbs again. The keyboard is somewhere else already, or it goes to the content by itself.
    fn end_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_list(window, cx);
        if self.editing.take().is_some() {
            cx.notify();
        }
    }

    /// F4 and the chevron at the end of the address: edits it and lists the last places. A second time closes the list.
    pub(crate) fn show_recent_locations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_list(window, cx) {
            return;
        }
        if self.editing.is_none() {
            self.edit_address(window, cx);
        }
        let recent = Registry::get(cx).addresses.clone().recent(cx);
        let content = if recent.is_empty() {
            ListContent::Note("No recent locations".into())
        } else {
            ListContent::Suggestions(recent)
        };
        self.show_list(content, window, cx);
    }

    /// The list, while it is open. A resize or another window closes it.
    fn list(&self, window: &mut Window, cx: &mut App) -> Option<Entity<AddressList>> {
        let list = self.editing.as_ref()?.list.as_ref()?;
        let is_open = OverlayStack::of(window, cx).read(cx).is_open(list.overlay);
        is_open.then(|| list.view.clone())
    }

    fn show_list(&mut self, content: ListContent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(list) = self.list(window, cx) {
            list.update(cx, |list, cx| list.set_content(content, cx));
            return;
        }
        let Some(editing) = &mut self.editing else {
            return;
        };
        let mut bounds = self.address_bounds.bounds();
        let view = cx.new(|cx| AddressList::new(content, bounds.size.width, cx));
        let chosen = cx.subscribe_in(
            &view,
            window,
            |row, list, SuggestionChosen(index): &SuggestionChosen, window, cx| {
                let text = list
                    .read(cx)
                    .suggestion(*index)
                    .map(|suggestion| suggestion.text.clone());
                if let Some(text) = text {
                    row.go_to(text, OpenIn::Here, window, cx);
                }
            },
        );
        // A menu opens closer to its button than a list to its field.
        bounds.size.height += LIST_GAP - crate::overlay::MENU_GAP;
        let mut options =
            OverlayOptions::flyout(Placement::Below(bounds), OverlayMotion::None).without_focus();
        // It belongs to the field, which closes it. The rest of the window stays as it is.
        options.blocks_pointer = false;
        options.closes_on_press_outside = false;
        let overlay = show_overlay(view.clone(), options, window, cx);
        editing.list = Some(OpenList {
            overlay,
            view,
            _chosen: chosen,
        });
    }

    /// Returns whether it was open.
    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(list) = self
            .editing
            .as_mut()
            .and_then(|editing| editing.list.take())
        else {
            return false;
        };
        OverlayStack::of(window, cx).update(cx, |overlays, cx| {
            let was_open = overlays.is_open(list.overlay);
            overlays.close(list.overlay, window, cx);
            was_open
        })
    }

    /// A press beside the field ends editing, whether what is there takes the keyboard or not.
    fn pressed_outside(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_list = self
            .list(window, cx)
            .is_some_and(|list| list.read(cx).bounds.bounds().contains(&event.position));
        if !in_list && !OverlayStack::has_keyboard(window, cx) {
            self.end_editing(window, cx);
        }
    }

    fn address_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.tab(cx).and_then(|tab| tab.location(cx));
        let list = self.list(window, cx);
        let chosen = list.as_ref().and_then(|list| {
            let chosen = list.read(cx).highlighted()?.text.clone();
            // Home and This PC are no folders in a path.
            let is_page = matches!(
                Location::parse(&chosen),
                Ok(Location::Home | Location::ThisPc)
            );
            (!is_page).then_some(chosen)
        });
        let Some(editing) = &mut self.editing else {
            return;
        };
        let mut text = editing.field.read(cx).text().clone();
        // A separator after a suggestion that was gone to with the arrows: it goes on inside that folder.
        if let Some(chosen) = chosen
            && let Some(separator) = separator_after(&editing.text, &text)
        {
            text = format!("{}{separator}", chosen.trim_end_matches(['\\', '/'])).into();
            editing
                .field
                .update(cx, |field, cx| field.set_text(text.clone(), cx));
        }
        editing.text = text.clone();
        editing.is_edited = true;
        editing.takes_first = false;
        if editing.going.take().is_some() {
            cx.notify();
        }
        editing
            .field
            .update(cx, |field, cx| field.set_error(None, cx));
        let suggestions =
            Registry::get(cx)
                .addresses
                .clone()
                .suggest(bare(&text), base.as_ref(), cx);
        editing.suggesting = Some(cx.spawn_in(window, {
            let text = text.clone();
            async move |row, cx| {
                let suggestions = suggestions.await;
                let later = row.update_in(cx, |row, window, cx| {
                    let addresses = Registry::get(cx).addresses.clone();
                    let later = addresses.suggest_later(bare(&text), cx);
                    row.show_suggestions(suggestions, later.is_none(), window, cx);
                    later
                });
                if let Ok(Some(later)) = later {
                    let suggestions = later.await;
                    row.update_in(cx, |row, window, cx| {
                        row.show_suggestions(suggestions, true, window, cx);
                    })
                    .ok();
                }
            }
        }));
        // Until the answer is there, what still fits stays, so that the list does not flicker with every letter.
        let fits =
            list.is_some_and(|list| list.update(cx, |list, cx| list.keep_fitting(bare(&text), cx)));
        if !fits {
            self.close_list(window, cx);
        }
    }

    /// `all`: nothing follows for this text.
    fn show_suggestions(
        &mut self,
        suggestions: Vec<Suggestion>,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_chosen = self
            .list(window, cx)
            .is_some_and(|list| list.read(cx).highlighted().is_some());
        let Some(editing) = &mut self.editing else {
            return;
        };
        if all {
            editing.suggesting = None;
            if std::mem::take(&mut editing.takes_first)
                && let Some(first) = suggestions.first()
            {
                self.take_suggestion(first.text.clone(), window, cx);
                return;
            }
        }
        if suggestions.is_empty() && !is_chosen {
            self.close_list(window, cx);
        } else {
            self.show_list(ListContent::Suggestions(suggestions), window, cx);
        }
    }

    /// Down and Up in the field.
    fn step_in_list(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.list(window, cx) {
            Some(list) => list.update(cx, |list, cx| list.step(down, cx)),
            None if down => self.show_recent_locations(window, cx),
            None => {}
        }
    }

    /// Tab: takes over the highlighted suggestion, or the first one, as soon as it is there. It never costs what was
    /// typed; Esc is for that. In an address that nobody has changed it is an ordinary Tab.
    fn complete(&mut self, _: &CompleteAddress, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.list(window, cx).and_then(|list| {
            let list = list.read(cx);
            let suggestion = list.highlighted().or_else(|| list.suggestion(0))?;
            Some(suggestion.text.clone())
        });
        match (text, &mut self.editing) {
            (Some(text), Some(_)) => self.take_suggestion(text, window, cx),
            (None, Some(editing)) if editing.is_edited => {
                editing.takes_first = editing.suggesting.is_some();
            }
            _ => cx.propagate(),
        }
    }

    fn take_suggestion(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.close_list(window, cx);
        let Some(editing) = &mut self.editing else {
            return;
        };
        editing.text = text.clone();
        editing.is_edited = true;
        editing.takes_first = false;
        editing.suggesting = None;
        editing
            .field
            .update(cx, |field, cx| field.set_text(text, cx));
    }

    /// Enter: the highlighted suggestion, or what the field says.
    fn go(&mut self, open_in: OpenIn, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.list(window, cx).and_then(|list| {
            let list = list.read(cx);
            list.highlighted().map(|suggestion| suggestion.text.clone())
        });
        let typed = self
            .editing
            .as_ref()
            .map(|editing| editing.field.read(cx).text().clone());
        if let Some(text) = chosen.or(typed) {
            self.go_to(text, open_in, window, cx);
        }
    }

    fn go_to(
        &mut self,
        text: SharedString,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = self.tab(cx).and_then(|tab| tab.location(cx));
        let Some(editing) = &mut self.editing else {
            return;
        };
        if bare(&text).is_empty() {
            self.end_editing(window, cx);
            return;
        }
        // Enter again, because the server is slow. Asking it anew would only take longer.
        let is_going = |going: &Going| going.text == text && going.open_in == open_in;
        if editing.going.as_ref().is_some_and(is_going) {
            return;
        }
        // Also when a suggestion was chosen: it is what is wrong if it leads nowhere.
        editing.text = text.clone();
        editing.takes_first = false;
        editing.suggesting = None;
        editing
            .field
            .update(cx, |field, cx| field.set_text(text.clone(), cx));
        let destination =
            Registry::get(cx)
                .addresses
                .clone()
                .resolve(bare(&text), base.as_ref(), cx);
        let looking = cx.spawn_in(window, {
            let text = text.clone();
            async move |row, cx| {
                let destination = destination.await;
                row.update_in(cx, |row, window, cx| {
                    row.arrive(&text, destination, open_in, window, cx);
                })
                .ok();
            }
        });
        let shows_bar = !cx.reduce_motion();
        let bar = (!shows_bar).then(|| {
            cx.spawn(async move |row, cx| {
                cx.background_executor().timer(BAR_DELAY).await;
                row.update(cx, |row, cx| {
                    let editing = row.editing.as_mut();
                    if let Some(going) = editing.and_then(|editing| editing.going.as_mut()) {
                        going.shows_bar = true;
                        cx.notify();
                    }
                })
                .ok();
            })
        });
        editing.going = Some(Going {
            text,
            open_in,
            shows_bar,
            _task: looking,
            _bar: bar,
        });
        // The answer to the key press while the place is looked up. After 300 ms there is a waiting bar too.
        self.close_list(window, cx);
        cx.notify();
    }

    fn arrive(
        &mut self,
        text: &str,
        destination: Result<Destination, SharedString>,
        open_in: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A place that no crate can show does not exist for the person.
        let destination = destination.and_then(|destination| match &destination {
            Destination::Place { location, .. }
                if TabRequest::for_location(location, cx).is_none() =>
            {
                Err(not_found(text))
            }
            _ => Ok(destination),
        });
        let destination = match destination {
            Ok(destination) => destination,
            Err(message) => {
                if let Some(editing) = &mut self.editing {
                    editing.going = None;
                    let error = Some(message.clone());
                    editing
                        .field
                        .update(cx, |field, cx| field.set_error(error, cx));
                }
                self.show_list(ListContent::Error(message), window, cx);
                return;
            }
        };
        self.end_editing(window, cx);
        self.workbench
            .update(cx, |workbench, cx| {
                // The place that is opened gets the keyboard, and so does the old one when nothing opens.
                workbench.focus_pane(Pane::Content, window, cx);
                match destination {
                    Destination::Place { location, select } => {
                        workbench.open_location(location, select, open_in, window, cx);
                    }
                    Destination::Tab(request) => {
                        workbench.open(request, OpenIn::NewTab, window, cx);
                    }
                    Destination::Elsewhere => {}
                }
            })
            .ok();
    }

    // Menus

    /// Where Back and Forward lead: a right click, 400 ms with the button down, or the Menu key.
    fn open_history(
        &mut self,
        button: usize,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hold = None;
        let Some(tab) = self.tab(cx) else {
            return;
        };
        let history = tab.history(cx);
        if history.entries.len() < 2 {
            return;
        }
        let entries: Vec<MenuEntry> = history
            .entries
            .into_iter()
            .enumerate()
            .rev()
            .map(|(index, entry)| {
                let is_current = index == history.current;
                let workbench = self.workbench.clone();
                MenuItem::new(format!("history:{index}"), entry.name)
                    .icon(entry.icon)
                    .kind(MenuItemKind::Radio(is_current))
                    .on_choose(move |window, cx| {
                        workbench
                            .update(cx, |workbench, cx| {
                                if !is_current {
                                    workbench.navigate(NavigateTo::History(index), window, cx);
                                }
                            })
                            .ok();
                    })
                    .into()
            })
            .collect();
        let menu = show_menu(
            entries,
            MenuOptions {
                name: "History".into(),
                placement: Placement::Below(self.history_bounds[button].bounds()),
                by_keyboard,
            },
            window,
            cx,
        );
        self.menu.set(BUTTONS[button], menu);
    }

    /// Shift+F10 and the Menu key in the address.
    fn open_focused_crumb_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.address.focused_id(window).and_then(|id| {
            let index = id.strip_prefix("address.crumb:")?;
            index.parse::<usize>().ok()
        });
        let bounds = match index {
            Some(_) => &self.crumb_bounds,
            None => &self.address_bounds,
        };
        let placement = Placement::Below(bounds.bounds());
        self.open_address_menu(index, placement, true, window, cx);
    }

    /// The menu of a crumb, or of the whole address.
    fn open_address_menu(
        &mut self,
        crumb: Option<usize>,
        placement: Placement,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(address) = self.tab(cx).and_then(|tab| tab.address(cx)) else {
            return;
        };
        let last = address.crumbs.len().saturating_sub(1);
        let crumb = crumb.unwrap_or(last);
        let location = address
            .crumbs
            .get(crumb)
            .and_then(|crumb| crumb.location.clone());
        let text = match &location {
            // The last crumb is the whole address, which the tab may write in its own way.
            Some(location) if crumb != last => location.to_string(),
            _ => address.text.to_string(),
        };
        let mut entries: Vec<MenuEntry> = vec![
            MenuItem::new("copyaddress", "Copy address")
                .icon(IconName::Copy)
                .on_choose(move |_, cx| {
                    let text = ClipboardItem::new_string(text.clone());
                    cx.write_clipboard(ClipboardKind::Standard, text);
                })
                .into(),
            MenuItem::new("editaddress", "Edit address")
                .shortcut(keymap::shortcut("address.edit", cx))
                .on_choose(|window, cx| Workbench::run(&EditAddress, window, cx))
                .into(),
        ];
        if let Some(location) = location {
            entries.push(MenuEntry::Separator);
            let workbench = self.workbench.clone();
            let place = location.clone();
            entries.push(
                MenuItem::new("openinnewtab", "Open in new tab")
                    .on_choose(move |window, cx| {
                        open_outer(&workbench, place.clone(), window, cx);
                    })
                    .into(),
            );
            let terminals = Registry::get(cx)
                .tab_kinds
                .iter()
                .any(|kind| kind.id == TERMINAL_KIND && (kind.serves)(&location));
            if terminals {
                let workbench = self.workbench.clone();
                entries.push(
                    MenuItem::new("openinterminal", "Open in terminal")
                        .icon(IconName::Terminal)
                        .on_choose(move |window, cx| {
                            let request = TabRequest::new(TERMINAL_KIND).location(location.clone());
                            workbench
                                .update(cx, |workbench, cx| {
                                    workbench.open(request, OpenIn::NewTab, window, cx);
                                })
                                .ok();
                        })
                        .into(),
                );
            }
        }
        show_menu(
            entries,
            MenuOptions {
                name: "Context menu".into(),
                placement,
                by_keyboard,
            },
            window,
            cx,
        );
    }

    fn tab(&self, cx: &App) -> Option<Box<dyn TabHandle>> {
        let workbench = self.workbench.upgrade()?;
        workbench.read(cx).active_tab().map(TabHandle::boxed_clone)
    }

    fn navigate(&self, to: NavigateTo, window: &mut Window, cx: &mut App) {
        self.workbench
            .update(cx, |workbench, cx| workbench.navigate(to, window, cx))
            .ok();
    }

    /// The folders inside a crumb. The tab reads them, so the menu can open a little later.
    fn open_crumb_menu(
        &mut self,
        index: usize,
        press: &Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab(cx) else {
            return;
        };
        let name: SharedString = tab
            .address(cx)
            .and_then(|address| Some(address.crumbs.get(index)?.name.clone()))
            .unwrap_or_default();
        let entries = tab.crumb_menu(index, window, cx);
        let (bounds, by_keyboard) = (press.bounds, press.by_keyboard());
        self.loading = Some(cx.spawn_in(window, async move |row, cx| {
            let entries = entries.await;
            row.update_in(cx, |row, window, cx| {
                let menu = show_menu(
                    entries,
                    MenuOptions {
                        name: format!("Folders in {name}").into(),
                        placement: Placement::Below(bounds),
                        by_keyboard,
                    },
                    window,
                    cx,
                );
                row.menu.set(format!("{}.menu", crumb_id(index)), menu);
                cx.notify();
            })
            .ok();
        }));
    }

    /// The menu of the crumbs that had no room: the nearest one first, as in File Explorer.
    fn open_hidden_crumbs(
        &mut self,
        crumbs: &[Crumb],
        press: &Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries: Vec<MenuEntry> = crumbs
            .iter()
            .enumerate()
            .rev()
            .map(|(index, crumb)| {
                let workbench = self.workbench.clone();
                MenuItem::new(format!("crumb:{index}"), crumb.name.clone())
                    .icon(IconName::Folder)
                    .on_choose(move |window, cx| {
                        workbench
                            .update(cx, |workbench, cx| {
                                workbench.navigate(NavigateTo::Crumb(index), window, cx);
                            })
                            .ok();
                    })
                    .into()
            })
            .collect();
        let menu = show_menu(
            entries,
            MenuOptions {
                name: "Hidden folders".into(),
                placement: Placement::Below(press.bounds),
                by_keyboard: press.by_keyboard(),
            },
            window,
            cx,
        );
        self.menu.set(HIDDEN_CRUMBS, menu);
        cx.notify();
    }

    fn render_toolbar(
        &self,
        navigation: Navigation,
        with_nav_button: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = |id: &'static str,
                      icon: IconName,
                      name: &'static str,
                      enabled: bool,
                      command: &str,
                      cx: &App| {
            IconButton::new(id, icon, name)
                .icon_size(metrics::NAVIGATION_GLYPH_SIZE)
                .disabled(!enabled)
                .shortcut(keymap::shortcut(command, cx))
                .when_some(self.toolbar.handle(id), |button, handle| {
                    button.track_focus(&handle)
                })
        };
        // Around Back and Forward: these also answer to a long press and to a right click. It hides the drag area of the
        // title bar for the button in it.
        let with_history = |button: usize, content: IconButton, cx: &mut Context<Self>| {
            div()
                .id(("history", button))
                .occlude()
                .probe_bounds(&self.history_bounds[button])
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |row, _, window, cx| {
                        row.hold = Some(cx.spawn_in(window, async move |row, cx| {
                            cx.background_executor().timer(HOLD).await;
                            row.update_in(cx, |row, window, cx| {
                                row.open_history(button, false, window, cx);
                            })
                            .ok();
                        }));
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|row, _, _, _| row.hold = None),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|row, _, _, _| row.hold = None),
                )
                .on_mouse_down(MouseButton::Right, |_, window, _| window.prevent_default())
                .on_aux_click(cx.listener(move |row, event: &ClickEvent, window, cx| {
                    if event.is_right_click() {
                        row.open_history(button, false, window, cx);
                    }
                }))
                .child(content)
        };
        let back = button(
            BUTTONS[0],
            IconName::Back,
            "Back",
            navigation.back,
            "go.back",
            cx,
        )
        .on_press(|_, window, cx| Workbench::run(&GoBack, window, cx));
        let forward = button(
            BUTTONS[1],
            IconName::Forward,
            "Forward",
            navigation.forward,
            "go.forward",
            cx,
        )
        .on_press(|_, window, cx| Workbench::run(&GoForward, window, cx));
        div()
            .control("toolbar", Role::Toolbar, "Navigation")
            .key_context(context::TOOLBAR)
            .on_action(cx.listener(|row, _: &MoveLeft, window, cx| {
                row.toolbar.step(-1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveRight, window, cx| {
                row.toolbar.step(1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveFirst, window, cx| {
                row.toolbar.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveLast, window, cx| {
                row.toolbar.step(isize::MAX, window, cx);
            }))
            .on_action(cx.listener(|row, _: &ShowContextMenu, window, cx| {
                let focused = row.toolbar.focused_id(window);
                let button = BUTTONS[..2]
                    .iter()
                    .position(|id| focused.as_deref() == Some(id));
                if let Some(button) = button {
                    row.open_history(button, true, window, cx);
                }
            }))
            .flex()
            .flex_none()
            .gap(metrics::SPACE_XS)
            .when(with_nav_button, |bar| {
                bar.child(
                    button(
                        NAV_BUTTON,
                        IconName::Navigation,
                        "Navigation pane",
                        true,
                        "",
                        cx,
                    )
                    .occlude()
                    .on_press(cx.listener(|row, _: &Press, window, cx| {
                        row.workbench
                            .update(cx, |workbench, cx| {
                                workbench.toggle_nav_flyout(window, cx);
                            })
                            .ok();
                    })),
                )
            })
            .child(with_history(0, back, cx))
            .child(with_history(1, forward, cx))
            .child(
                button(BUTTONS[2], IconName::Up, "Up", navigation.up, "go.up", cx)
                    .occlude()
                    .on_press(|_, window, cx| Workbench::run(&GoUp, window, cx)),
            )
            .child(
                button(
                    BUTTONS[3],
                    IconName::Refresh,
                    "Refresh",
                    navigation.refresh,
                    "go.refresh",
                    cx,
                )
                .occlude()
                .on_press(|_, window, cx| Workbench::run(&Refresh, window, cx)),
            )
    }

    /// A button with text in the address: a folder, or the one that holds the folders without room.
    fn crumb_button(&self, id: &SharedString, name: SharedString, cx: &App) -> Stateful<Div> {
        let theme = cx.theme();
        let colors = theme.colors;
        div()
            .control(id.clone(), Role::Button, name)
            .flex()
            .items_center()
            .h(px(24.))
            .px(CRUMB_PADDING)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| {
                style
                    .bg(colors.subtle_fill_color_tertiary)
                    .text_color(colors.text_fill_color_secondary)
            })
            .when_some(self.address.handle(id), |button, handle| {
                button.track_focus(&handle)
            })
            .focus_ring(&theme)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                // Not a press on the empty part of the bar, which edits the address.
                cx.stop_propagation();
            })
    }

    fn render_crumb(
        &self,
        index: usize,
        crumb: &Crumb,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = crumb_id(index);
        let button = self
            .crumb_button(&id, crumb.name.clone(), cx)
            // The current folder's name is the only one that may be cut off.
            .map(|button| {
                if is_last {
                    button.min_w_0()
                } else {
                    button.flex_none()
                }
            })
            .when(self.address.current() == Some(&id), |button| {
                button.probe_bounds(&self.crumb_bounds)
            })
            .on_mouse_down(MouseButton::Middle, |_, window, _| window.prevent_default())
            .on_mouse_down(MouseButton::Right, |_, window, _| window.prevent_default())
            .on_click(cx.listener({
                let location = crumb.location.clone();
                move |row, event: &ClickEvent, window, cx| match &location {
                    Some(location) if event.modifiers().control => {
                        open_outer(&row.workbench, location.clone(), window, cx);
                    }
                    _ => row.navigate(NavigateTo::Crumb(index), window, cx),
                }
            }))
            .on_aux_click(cx.listener({
                let location = crumb.location.clone();
                move |row, event: &ClickEvent, window, cx| {
                    // The bar around it has a menu of its own.
                    cx.stop_propagation();
                    if event.is_right_click() {
                        let placement = Placement::At(event.position());
                        row.open_address_menu(Some(index), placement, false, window, cx);
                    } else if event.is_middle_click()
                        && let Some(location) = &location
                    {
                        open_outer(&row.workbench, location.clone(), window, cx);
                    }
                }
            }))
            .child(Label::new(crumb.name.clone()));
        accept_drops(
            button,
            crumb.location.clone(),
            DropPart::Crumb,
            &self.workbench,
            cx,
        )
    }

    fn render_chevron(&self, index: usize, name: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let id = SharedString::from(format!("{}.menu", crumb_id(index)));
        let open = self.menu.is(&id);
        IconButton::new(
            id.clone(),
            if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            format!("Folders in {name}"),
        )
        .size(CHEVRON_WIDTH, px(24.))
        .subdued()
        // Otherwise the press itself starts editing, and this button is gone before it is released.
        .occlude()
        .expanded(open)
        .when_some(self.address.handle(&id), |button, handle| {
            button.track_focus(&handle)
        })
        .on_press(cx.listener(move |row, press: &Press, window, cx| {
            row.open_crumb_menu(index, press, window, cx);
        }))
    }

    /// `shown` are the crumbs there is room for.
    fn render_address(
        &self,
        icon: Option<IconSource>,
        address: Option<Address>,
        shown: Range<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let crumbs = address.map(|address| address.crumbs).unwrap_or_default();
        let hidden: Vec<Crumb> = crumbs[..shown.start].to_vec();
        let count = crumbs.len();
        let mut parts: Vec<AnyElement> = Vec::new();
        for (index, crumb) in crumbs.iter().enumerate().skip(shown.start) {
            let is_last = index + 1 == count;
            parts.push(
                self.render_crumb(index, crumb, is_last, cx)
                    .into_any_element(),
            );
            if crumb.has_menu {
                parts.push(
                    self.render_chevron(index, &crumb.name, cx)
                        .into_any_element(),
                );
            } else if !is_last {
                parts.push(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .w(CHEVRON_WIDTH)
                        .text_color(colors.text_fill_color_secondary)
                        .child(Icon::new(IconName::ChevronRight))
                        .into_any_element(),
                );
            }
        }

        div()
            .control("address", Role::Group, "Address bar")
            .key_context(context::ADDRESS_BAR)
            .on_action(cx.listener(|row, _: &MoveLeft, window, cx| {
                row.address.step(-1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveRight, window, cx| {
                row.address.step(1, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveFirst, window, cx| {
                row.address.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveLast, window, cx| {
                row.address.step(isize::MAX, window, cx);
            }))
            .on_action(cx.listener(Self::open_focused_crumb_menu))
            .occlude()
            .probe_bounds(&self.address_bounds)
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(metrics::CONTROL_HEIGHT)
            .px(metrics::SPACE_XS)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .bg(colors.control_fill_color_default)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .hover(|style| style.bg(colors.control_fill_color_secondary))
            // The icon and the empty part of the bar start editing.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                Workbench::run(&EditAddress, window, cx);
            })
            .on_mouse_down(MouseButton::Right, |_, window, _| window.prevent_default())
            .on_aux_click(cx.listener(|row, event: &ClickEvent, window, cx| {
                if event.is_right_click() {
                    let placement = Placement::At(event.position());
                    row.open_address_menu(None, placement, false, window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(28.))
                    .children(icon.map(|icon| Icon::new(icon).size(metrics::ICON_SIZE))),
            )
            .when(!hidden.is_empty(), |bar| {
                let probe = BoundsProbe::new();
                bar.child(
                    self.crumb_button(&HIDDEN_CRUMBS.into(), "Hidden folders".into(), cx)
                        .flex_none()
                        .text_color(colors.text_fill_color_secondary)
                        .aria_expanded(self.menu.is(HIDDEN_CRUMBS))
                        .when(self.menu.is(HIDDEN_CRUMBS), |button| {
                            button.bg(colors.subtle_fill_color_secondary)
                        })
                        .child("\u{ab}")
                        .probe_bounds(&probe)
                        .on_click(cx.listener(move |row, event: &ClickEvent, window, cx| {
                            let press = Press {
                                event: event.clone(),
                                bounds: probe.bounds(),
                            };
                            row.open_hidden_crumbs(&hidden, &press, window, cx);
                        })),
                )
            })
            .children(parts)
            .child(div().flex_1())
            .child(
                IconButton::new(RECENT, IconName::ChevronDown, "Recent locations")
                    .size(px(24.), px(24.))
                    .subdued()
                    // Otherwise the press itself starts editing, and this button is gone before it is released.
                    .occlude()
                    .shortcut(keymap::shortcut("address.recent", cx))
                    .when_some(self.address.handle(RECENT), |button, handle| {
                        button.track_focus(&handle)
                    })
                    .on_press(|_, window, cx| Workbench::run(&ShowRecentLocations, window, cx)),
            )
    }

    /// The field in place of the crumbs. It keeps the place and the name of the address.
    fn render_editing(
        &self,
        field: Entity<TextField>,
        shows_bar: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .control("address", Role::Group, "Address bar")
            .key_context(context::ADDRESS_BAR)
            .on_action(cx.listener(|row, _: &GoToAddress, window, cx| {
                row.go(OpenIn::Here, window, cx);
            }))
            .on_action(cx.listener(|row, _: &GoToAddressInNewTab, window, cx| {
                row.go(OpenIn::NewTab, window, cx);
            }))
            .on_action(cx.listener(|row, _: &LeaveAddress, window, cx| {
                row.end_editing(window, cx);
                row.focus_content(window, cx);
            }))
            .on_action(cx.listener(Self::complete))
            .on_action(cx.listener(|row, _: &MoveDown, window, cx| {
                row.step_in_list(true, window, cx);
            }))
            .on_action(cx.listener(|row, _: &MoveUp, window, cx| {
                row.step_in_list(false, window, cx);
            }))
            .on_mouse_down_out(cx.listener(Self::pressed_outside))
            .probe_bounds(&self.address_bounds)
            .relative()
            .flex_1()
            .min_w_0()
            .child(field)
            .when(shows_bar, |address| {
                // Below the field, because the line at its lower edge says that it has the keyboard.
                address.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_full()
                        .mt(WAITING_GAP)
                        .child(ProgressBar::waiting(
                            "address.waiting",
                            "Looking up the address",
                        )),
                )
            })
    }

    fn render_search(
        &self,
        place: SearchPlace,
        enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if place == SearchPlace::Button {
            let name = self.search.read(cx).name().clone();
            return IconButton::new("search", IconName::Search, name)
                .shortcut(keymap::shortcut("search.focus", cx))
                .disabled(!enabled)
                .occlude()
                .track_focus(&self.search.focus_handle(cx))
                .on_press(cx.listener(|row, _: &Press, window, cx| row.focus_search(window, cx)))
                .into_any_element();
        }
        let state = self.tab(cx).map(|tab| tab.search_state(cx));
        let state = state.filter(|_| enabled).unwrap_or_default();
        let note = state.note.filter(|note| !note.is_empty());
        // An empty box that nobody is in shows only what it is for.
        let is_used = !self.search.read(cx).text().is_empty()
            || self.search.focus_handle(cx).is_focused(window)
            || self.scope.is_focused(window)
            || self.menu.is(SCOPE)
            || state.scope != SearchScope::default();
        let with_scopes = state.scopes.len() > 1 && is_used;
        let mut room = Pixels::ZERO;
        if let Some(note) = &note {
            room += list_text_width(note, &cx.theme().fonts, window) + metrics::SPACE_XS;
        }
        if with_scopes {
            room += metrics::SMALL_BUTTON_SIZE - metrics::SPACE_XS;
        }
        (self.search).update(cx, |search, cx| search.set_trailing_space(room, cx));
        div()
            .key_context(context::SEARCH_BOX)
            .on_action(cx.listener(|row, _: &EnterResults, window, cx| {
                if !row.search_step(SearchStep::Next, window, cx) {
                    row.focus_content(window, cx);
                }
            }))
            .on_action(cx.listener(|row, _: &MoveDown, window, cx| {
                if !row.search_step(SearchStep::Down, window, cx) {
                    row.focus_content(window, cx);
                }
            }))
            .on_action(cx.listener(|row, _: &MoveUp, window, cx| {
                row.search_step(SearchStep::Up, window, cx);
            }))
            .on_action(cx.listener(|row, _: &NextMatch, window, cx| {
                if !row.search_step(SearchStep::Next, window, cx) {
                    row.focus_search(window, cx);
                }
            }))
            .on_action(cx.listener(|row, _: &PreviousMatch, window, cx| {
                row.search_step(SearchStep::Previous, window, cx);
            }))
            .on_action(cx.listener(|row, _: &ClearSearch, window, cx| {
                row.clear_search(window, cx);
            }))
            .map(|field| match place {
                SearchPlace::OverAddress => field.flex_1().min_w_0(),
                _ => field.flex_none().w(metrics::SEARCH_WIDTH),
            })
            .relative()
            .child(self.search.clone())
            .child(
                // Over the room that the field keeps free at its end.
                div()
                    .absolute()
                    .top_0()
                    .right(metrics::SPACE_XS)
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(metrics::SPACE_XS)
                    .when_some(note, |end, note| {
                        end.child(
                            div()
                                .control("search.note", Role::Status, note.clone())
                                .text_color(cx.theme().colors.text_fill_color_secondary)
                                .child(note),
                        )
                    })
                    .when(with_scopes, |end| {
                        end.child(
                            IconButton::new(SCOPE, IconName::ChevronDown, SCOPE_NAME)
                                .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE)
                                .icon_size(metrics::CHEVRON_SIZE)
                                .occlude()
                                .expanded(self.menu.is(SCOPE))
                                .track_focus(&self.scope)
                                .on_press(cx.listener(|row, press: &Press, window, cx| {
                                    row.open_scopes(press, window, cx);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The width the crumbs can use, worked out from the window. Measuring it after the layout would show the wrong
    /// crumbs for one frame while the window is resized.
    fn crumb_space(
        layout: &ShellLayout,
        with_nav_button: bool,
        search_box: bool,
        window: &Window,
    ) -> Pixels {
        let gap = metrics::SPACE_XS;
        let buttons = if with_nav_button { 5. } else { 4. };
        let search = if search_box {
            metrics::SEARCH_WIDTH
        } else {
            metrics::ICON_BUTTON_SIZE
        };
        let captions = if layout.side_tabs {
            DRAG_WIDTH + caption::width(window)
        } else {
            metrics::SPACE_S
        };
        window.viewport_size().width
            - layout.side_width()
            - metrics::SPACE_S
            - (metrics::ICON_BUTTON_SIZE + gap) * buttons
            - gap
            - search
            - captions
            - ADDRESS_HEAD
            - ADDRESS_TAIL
    }
}

/// How the search box is there.
#[derive(Clone, Copy, PartialEq)]
enum SearchPlace {
    Box,
    /// The window has no room for it: a button that opens it.
    Button,
    /// It was opened with that button.
    OverAddress,
}

/// The kind of tab that "Open in terminal" makes. It is there when a crate has registered it.
const TERMINAL_KIND: &str = "terminal";

/// The separator, when it is all that was typed since `before`: behind it, or in place of all of it while it was selected.
fn separator_after(before: &str, now: &str) -> Option<char> {
    let typed = now.strip_prefix(before).unwrap_or(now);
    let separator = typed.chars().next()?;
    (typed.len() == 1 && matches!(separator, '\\' | '/')).then_some(separator)
}

/// Opens a folder of the address in a tab behind the current one.
fn open_outer(
    workbench: &WeakEntity<Workbench>,
    location: Location,
    window: &mut Window,
    cx: &mut App,
) {
    workbench
        .update(cx, |workbench, cx| {
            workbench.open_outer(location, OpenIn::Background, window, cx);
        })
        .ok();
}

fn crumb_id(index: usize) -> SharedString {
    format!("address.crumb:{index}").into()
}

fn crumb_width(crumb: &Crumb, is_last: bool, fonts: &Fonts, window: &Window) -> Pixels {
    let chevron = if crumb.has_menu || !is_last {
        CHEVRON_WIDTH
    } else {
        Pixels::ZERO
    };
    list_text_width(&crumb.name, fonts, window) + CRUMB_PADDING * 2. + chevron
}

impl Render for NavigationRow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let layout = ShellLayout::get(cx);
        let fit = layout.fit(window);
        let with_nav_button = !fit.nav_pane;
        let tab = self.tab(cx);
        let navigation = tab
            .as_ref()
            .map(|tab| tab.navigation(cx))
            .unwrap_or_default();
        let address = tab.as_ref().and_then(|tab| tab.address(cx));
        let icon = tab.as_ref().map(|tab| tab.icon(cx));
        let searchable = tab
            .as_ref()
            .is_some_and(|tab| tab.search_hint(cx).is_some());
        let search = if fit.search_box {
            SearchPlace::Box
        } else if self.search_open || !self.search.read(cx).text().is_empty() {
            SearchPlace::OverAddress
        } else {
            SearchPlace::Button
        };
        let editing = self.editing.as_ref().map(|editing| {
            let going = editing.going.as_ref();
            (
                editing.field.clone(),
                going.is_some_and(|going| going.shows_bar),
            )
        });

        let crumbs = address.as_ref().map_or(&[][..], |address| &address.crumbs);
        let count = crumbs.len();
        let widths: Vec<_> = crumbs
            .iter()
            .enumerate()
            .map(|(index, crumb)| crumb_width(crumb, index + 1 == count, &theme.fonts, window))
            .collect();
        let space = Self::crumb_space(&layout, with_nav_button, fit.search_box, window);
        let shown = visible_crumbs(&widths, space);

        let enabled = [
            navigation.back,
            navigation.forward,
            navigation.up,
            navigation.refresh,
        ];
        let buttons = with_nav_button.then_some(NAV_BUTTON).into_iter().chain(
            BUTTONS
                .into_iter()
                .zip(enabled)
                .filter_map(|(id, enabled)| enabled.then_some(id)),
        );
        self.toolbar.set_items(buttons, window, cx);
        let mut stops: Vec<SharedString> = Vec::new();
        if shown.start > 0 {
            stops.push(HIDDEN_CRUMBS.into());
        }
        for index in shown.clone() {
            stops.push(crumb_id(index));
            if crumbs[index].has_menu {
                stops.push(format!("{}.menu", crumb_id(index)).into());
            }
        }
        stops.push(RECENT.into());
        self.address.set_items(stops, window, cx);

        div()
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .size_full()
            .flex()
            .items_center()
            .px(metrics::SPACE_S)
            .gap(metrics::SPACE_XS)
            .type_list(&theme.fonts)
            .child(self.render_toolbar(navigation, with_nav_button, cx))
            .map(|row| match editing {
                _ if search == SearchPlace::OverAddress => row,
                Some((field, shows_bar)) => row.child(self.render_editing(field, shows_bar, cx)),
                None => row.child(self.render_address(icon, address, shown, cx)),
            })
            .child(self.render_search(search, searchable, window, cx))
            .when(layout.side_tabs, |row| {
                // With tabs down the side this row is the title bar. Everything in it that takes clicks hides the drag
                // area behind it.
                row.window_control_area(WindowControlArea::Drag)
                    .pr(DRAG_WIDTH + caption::width(window) - metrics::SPACE_XS)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_separator_is_seen_wherever_it_replaces_everything() {
        assert_eq!(separator_after("wi", "wi\\"), Some('\\'));
        assert_eq!(separator_after("wi", "wi/"), Some('/'));
        assert_eq!(separator_after(r"C:\work", r"\"), Some('\\'));
        for (before, now) in [("wi", "win"), ("wi", "w"), ("wi", ""), ("wi", r"w\i")] {
            assert_eq!(separator_after(before, now), None, "{now}");
        }
    }

    #[test]
    fn crumbs_leave_from_the_start() {
        let widths = [px(80.), px(120.), px(70.), px(60.), px(100.)];
        assert_eq!(visible_crumbs(&widths, px(430.)), 0..5);
        assert_eq!(visible_crumbs(&widths, px(429.)), 1..5);
        assert_eq!(visible_crumbs(&widths, px(300.)), 2..5);
        assert_eq!(visible_crumbs(&widths, px(130.)), 4..5);
        assert_eq!(
            visible_crumbs(&widths, px(10.)),
            4..5,
            "the last one always stays"
        );
        assert_eq!(visible_crumbs(&[], px(10.)), 0..0);
    }
}
