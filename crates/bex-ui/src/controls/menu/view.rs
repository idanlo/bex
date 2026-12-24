use std::{ops::Range, rc::Rc, time::Duration};

use gpui::{
    Anchor, AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, DismissEvent, Div,
    Entity, EventEmitter, FocusHandle, Focusable, Global, HoverListenerMode,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseMoveEvent, ParentElement as _, Pixels,
    Point, Render, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Toggled, Window, anchored, div, point,
    prelude::FluentBuilder as _, px, size,
};

use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Elevation, Icon, IconName,
    IconSource, Label, Scrollbar, TooltipExt as _, TooltipPlacement, TypeExt as _, list_text_width,
    metrics,
    motion::{self, Side},
};

use super::{
    Choose, MenuEntry, MenuItem, MenuItemKind, MenuKey, MenuLook, MenuPlace, aim::Aim,
    lines::Lines, tidy,
};

/// How long the pointer rests on an item before its submenu opens, or before the submenu of another item closes.
const REST: Duration = Duration::from_millis(200);
/// How far a submenu travels while it fades in, as a menu does.
const TRAVEL: Pixels = px(4.);
/// The key context of an open menu.
const KEY_CONTEXT: &str = "Menu";
/// An item and the shape in it, which lights up when any part of the item is pressed.
const ITEM_GROUP: &str = "menu.item";

/// A submenu tells its parent what happened in it.
enum SubmenuEvent {
    /// Left or Esc: back to the parent.
    Back,
    /// The pointer is in it, or in a submenu of it.
    Entered,
    /// An item was chosen.
    Chosen(Option<Choose>),
}

/// Where an item is: its line, and its place in the line when that is an [`MenuEntry::IconRow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    line: usize,
    column: usize,
}

impl Spot {
    fn line(line: usize) -> Self {
        Self { line, column: 0 }
    }
}

struct Submenu {
    at: Spot,
    menu: Entity<Menu>,
    /// Counts the submenus of this menu, so that each one fades in.
    serial: usize,
    by_keyboard: bool,
    _events: Subscription,
}

/// The parts of a line that all lines of a menu share, so that names and shortcuts stand below each other.
#[derive(Clone, Copy)]
struct Columns {
    /// Something in the menu is checked or can be, and there are icons too. Otherwise the mark stands where the icon is.
    marks: bool,
    icons: bool,
    shortcut: Pixels,
}

type Present = Rc<dyn Fn(Entity<Menu>, MenuPlace, &mut Window, &mut App)>;

struct Presenter(Present);
impl Global for Presenter {}

/// An open menu.
///
/// `bex_workbench::show_menu` makes one and puts it above the window; nothing else is needed for a context menu or the
/// menu of a button. The view handles the pointer and [`MenuKey`], opens its submenus, and emits [`DismissEvent`] when
/// it wants to go. It draws everything but the shadow of the first menu, which fades in together with the overlay it is
/// in.
pub struct Menu {
    name: SharedString,
    entries: Vec<MenuEntry>,
    look: MenuLook,
    min_width: Pixels,
    by_keyboard: bool,
    is_submenu: bool,
    highlighted: Option<Spot>,
    /// The pointer highlighted it, so it goes out when the pointer leaves.
    by_pointer: bool,
    submenu: Option<Submenu>,
    opened: usize,
    focus_handle: FocusHandle,
    /// As of this frame.
    has_keyboard: bool,
    scroll: ScrollHandle,
    /// The line to scroll to in the next frame.
    reveal: Option<usize>,
    /// The space inside the frame.
    inside: BoundsProbe,
    pointer: Option<Point<Pixels>>,
    aim: Aim,
    /// The pointer rests on an item.
    resting: Option<Task<()>>,
    /// The entries are still being looked up.
    loading: Option<Task<()>>,
}

impl EventEmitter<DismissEvent> for Menu {}
impl EventEmitter<SubmenuEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Menu {
    /// A menu with these entries. `name` is what an accessibility tool calls it: the name of its button, or "Context
    /// menu".
    pub fn new(
        name: impl Into<SharedString>,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            name: name.into(),
            entries: tidy(entries),
            look: MenuLook::Commands,
            min_width: metrics::MENU_MIN_WIDTH,
            by_keyboard: false,
            is_submenu: false,
            highlighted: None,
            by_pointer: false,
            submenu: None,
            opened: 0,
            focus_handle: cx.focus_handle(),
            has_keyboard: false,
            scroll: ScrollHandle::new(),
            reveal: None,
            inside: BoundsProbe::new(),
            pointer: None,
            aim: Aim::default(),
            resting: None,
            loading: None,
        }
    }

    /// It was opened with a key: the first item is highlighted, and whoever shows it does not animate it.
    pub fn by_keyboard(mut self, by_keyboard: bool) -> Self {
        self.by_keyboard = by_keyboard;
        if by_keyboard && self.highlighted.is_none() {
            self.highlighted = self.next_from(None, 1);
        }
        self
    }

    /// Whether a key opened it.
    pub fn is_by_keyboard(&self) -> bool {
        self.by_keyboard
    }

    /// The choices of a dropdown, with the current one highlighted. As wide as the dropdown, or wider.
    pub(crate) fn choices(mut self, current: Option<usize>, width: Pixels) -> Self {
        self.look = MenuLook::Choices;
        self.min_width = width;
        self.highlighted = current.map(Spot::line);
        self
    }

    /// Where a menu of choices opens so that the current one lies over the dropdown. In a window without room for that
    /// it moves, and what does not fit is scrolled away.
    pub(crate) fn over(&mut self, field: Bounds<Pixels>, window: &Window, cx: &App) -> MenuPlace {
        let lines = self.lines(cx);
        let view = view_height(&lines, window);
        let current = lines.extent(self.highlighted.map_or(0, |spot| spot.line));
        let wanted = field.center().y - (current.start + current.end) / 2. - metrics::STROKE_WIDTH;
        let lowest = window.viewport_size().height
            - metrics::OVERLAY_WINDOW_MARGIN
            - view
            - metrics::STROKE_WIDTH * 2.;
        let top = wanted.min(lowest).max(metrics::OVERLAY_WINDOW_MARGIN);
        self.scroll
            .set_offset(point(px(0.), -lines.limit(top - wanted, view)));
        MenuPlace::Over(point(field.left(), top))
    }

    /// Says how controls of this crate show a menu above the window. `bex-workbench` does it with its overlay stack.
    pub fn set_presenter(
        cx: &mut App,
        present: impl Fn(Entity<Menu>, MenuPlace, &mut Window, &mut App) + 'static,
    ) {
        cx.set_global(Presenter(Rc::new(present)));
    }

    pub(crate) fn present(menu: Entity<Self>, at: MenuPlace, window: &mut Window, cx: &mut App) {
        match cx.try_global::<Presenter>() {
            Some(presenter) => (presenter.0.clone())(menu, at, window, cx),
            None => log::error!("no way to show a menu: Menu::set_presenter was not called"),
        }
    }

    // What is in the menu

    /// Shows a line that says so until the entries are there.
    fn load(&mut self, entries: Task<Vec<MenuEntry>>, window: &mut Window, cx: &mut Context<Self>) {
        self.entries = note("loading", "Loading\u{2026}");
        self.highlighted = None;
        self.loading = Some(cx.spawn_in(window, async move |menu, cx| {
            let entries = tidy(entries.await);
            menu.update(cx, |menu, cx| {
                menu.loading = None;
                menu.entries = if entries.is_empty() {
                    note("empty", "Nothing here")
                } else {
                    entries
                };
                menu.highlighted = menu.by_keyboard.then(|| menu.next_from(None, 1)).flatten();
                // The first lines are new under a pointer that has not moved.
                menu.pointer = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The items of a line.
    fn items(&self, line: usize) -> &[MenuItem] {
        self.entries.get(line).map_or(&[], MenuEntry::items)
    }

    fn item(&self, spot: Spot) -> Option<&MenuItem> {
        self.items(spot.line).get(spot.column)
    }

    fn opens(&self, spot: Spot) -> bool {
        self.item(spot)
            .is_some_and(|item| item.kind.is_submenu() && !item.disabled)
    }

    fn lines(&self, cx: &App) -> Lines {
        Lines::new(&self.entries, self.look, &cx.theme().sizes)
    }

    fn scrolled(&self) -> Pixels {
        -self.scroll.offset().y
    }

    // The keyboard

    /// The next line that can be highlighted, going around at the ends. Disabled items can be: a screen reader has to be
    /// able to read them, and Windows does it too.
    fn next_from(&self, from: Option<Spot>, step: isize) -> Option<Spot> {
        let count = self.entries.len() as isize;
        let mut line = match from {
            Some(spot) => spot.line as isize,
            None if step > 0 => -1,
            None => count,
        };
        for _ in 0..count {
            line = (line + step).rem_euclid(count);
            if !self.items(line as usize).is_empty() {
                return Some(Spot::line(line as usize));
            }
        }
        None
    }

    /// Moves the highlight with the keyboard. A submenu that the pointer had opened belongs to another item now.
    fn highlight(&mut self, spot: Option<Spot>, window: &mut Window, cx: &mut Context<Self>) {
        self.resting = None;
        self.close_submenu(window, cx);
        self.reveal = spot.map(|spot| spot.line);
        self.highlighted = spot;
        self.by_pointer = false;
        cx.notify();
    }

    fn step(&mut self, from: Option<Spot>, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.highlight(self.next_from(from, by), window, cx);
    }

    /// Left and Right in a row of icons. Says whether the highlight is in one.
    fn step_in_row(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(spot) = self.highlighted else {
            return false;
        };
        let Some(MenuEntry::IconRow(items)) = self.entries.get(spot.line) else {
            return false;
        };
        let column = spot
            .column
            .saturating_add_signed(by)
            .min(items.len().saturating_sub(1));
        self.highlight(Some(Spot { column, ..spot }), window, cx);
        true
    }

    /// PageUp and PageDown: as far as the menu is high.
    fn page(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let from = lines.extent(self.highlighted.map_or(0, |spot| spot.line));
        let step = view_height(&lines, window) - (from.end - from.start);
        let to = if down {
            lines
                .at(from.start + step)
                .unwrap_or(self.entries.len() - 1)
        } else {
            lines.at(from.start - step).unwrap_or(0)
        };
        let spot = if self.items(to).is_empty() {
            self.next_from(Some(Spot::line(to)), if down { 1 } else { -1 })
        } else {
            Some(Spot::line(to))
        };
        self.highlight(spot, window, cx);
    }

    fn on_menu_key(&mut self, key: &MenuKey, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            MenuKey::Up => self.step(self.highlighted, -1, window, cx),
            MenuKey::Down => self.step(self.highlighted, 1, window, cx),
            MenuKey::First => self.step(None, 1, window, cx),
            MenuKey::Last => self.step(None, -1, window, cx),
            MenuKey::Right => {
                if !self.step_in_row(1, window, cx)
                    && let Some(spot) = self.highlighted
                {
                    self.open_submenu(spot, true, window, cx);
                }
            }
            MenuKey::Left => {
                if !self.step_in_row(-1, window, cx) && self.is_submenu {
                    cx.emit(SubmenuEvent::Back);
                }
            }
            MenuKey::Choose => {
                if let Some(spot) = self.highlighted {
                    self.choose(spot, true, window, cx);
                }
            }
            MenuKey::Dismiss if self.is_submenu => cx.emit(SubmenuEvent::Back),
            MenuKey::Dismiss => cx.emit(DismissEvent),
        }
    }

    /// The first letter of a name chooses it. When several start with it, it goes from one to the next.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform {
            return;
        }
        if let page @ ("pageup" | "pagedown") = keystroke.key.as_str() {
            self.page(page == "pagedown", window, cx);
            cx.stop_propagation();
            return;
        }
        let Some(letter) = keystroke
            .key_char
            .as_deref()
            .and_then(|text| text.chars().next())
            .filter(|letter| !letter.is_control())
        else {
            return;
        };
        cx.stop_propagation();
        let wanted: String = letter.to_lowercase().collect();
        let mut matching = (0..self.entries.len())
            .flat_map(|line| (0..self.items(line).len()).map(move |column| Spot { line, column }))
            .filter(|spot| {
                self.item(*spot)
                    .is_some_and(|item| !item.disabled && starts_with(&item.name, &wanted))
            });
        let Some(first) = matching.next() else {
            return;
        };
        let mut others = matching.peekable();
        // Choosing at once is for commands. In a list of choices a letter only looks for one.
        if others.peek().is_none() && self.look == MenuLook::Commands {
            self.highlight(Some(first), window, cx);
            self.choose(first, true, window, cx);
            return;
        }
        let next = std::iter::once(first)
            .chain(others)
            .find(|spot| self.highlighted.is_none_or(|current| *spot > current))
            .unwrap_or(first);
        self.highlight(Some(next), window, cx);
    }

    // The pointer

    fn spot_at(&self, at: Point<Pixels>, cx: &App) -> Option<Spot> {
        let inside = self.inside.bounds();
        if !inside.contains(&at) {
            return None;
        }
        let line = self.lines(cx).at(at.y - inside.top() + self.scrolled())?;
        let items = self.items(line).len();
        if items == 0 {
            return None;
        }
        let row = inside.size.width - metrics::MENU_ITEM_MARGIN_X * 2.;
        let along = (at.x - inside.left() - metrics::MENU_ITEM_MARGIN_X) / row;
        let column = (along * items as f32).max(0.) as usize;
        Some(Spot {
            line,
            column: column.min(items - 1),
        })
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Windows also reports a move when something changes under a pointer that stays where it is. That must not take
        // the highlight away from the keyboard.
        if self.pointer.replace(event.position) != Some(event.position) {
            self.follow_pointer(event.position, window, cx);
        }
    }

    fn follow_pointer(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_submenu {
            cx.emit(SubmenuEvent::Entered);
        }
        // The keys go to the menu the pointer is in.
        if !self.focus_handle.is_focused(window) {
            window.focus(&self.focus_handle, cx);
        }
        let spot = self.spot_at(at, cx);
        if let Some(submenu) = &self.submenu {
            submenu.menu.update(cx, Self::left_for_parent);
            if spot == Some(submenu.at) {
                self.aim.on_owner(at);
            } else {
                let target = submenu.menu.read(cx).inside.bounds();
                if self.aim.heads_for(at, target) {
                    // It has not arrived, so it may still stop on the way.
                    self.rest_on(spot, window, cx);
                    return;
                }
            }
        }
        self.point_at(spot, window, cx);
    }

    fn point_at(&mut self, spot: Option<Spot>, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.submenu.as_ref().map(|submenu| submenu.at);
        // Between two items nothing is highlighted, except the one whose submenu is open.
        let highlighted = spot.or(owner);
        if self.highlighted == highlighted && self.by_pointer {
            if spot == owner {
                self.resting = None;
            }
            return;
        }
        self.highlighted = highlighted;
        self.by_pointer = true;
        self.resting = None;
        cx.notify();
        if spot != owner && (owner.is_some() || spot.is_some_and(|spot| self.opens(spot))) {
            self.rest_on(spot, window, cx);
        }
    }

    /// Opens and closes submenus when the pointer stays where it is for a moment.
    fn rest_on(&mut self, spot: Option<Spot>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spot) = spot else {
            self.resting = None;
            return;
        };
        self.resting = Some(cx.spawn_in(window, async move |menu, cx| {
            cx.background_executor().timer(REST).await;
            menu.update_in(cx, |menu, window, cx| {
                menu.resting = None;
                if menu.submenu.as_ref().is_some_and(|open| open.at != spot) {
                    menu.close_submenu(window, cx);
                }
                menu.highlighted = Some(spot);
                menu.by_pointer = true;
                if menu.opens(spot) {
                    menu.open_submenu(spot, false, window, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn on_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if hovered || !self.by_pointer {
            return;
        }
        self.resting = None;
        self.highlighted = self.submenu.as_ref().map(|submenu| submenu.at);
        cx.notify();
    }

    /// The wheel moved the lines under the pointer.
    fn on_scrolled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_submenu(window, cx);
        let at = window.mouse_position();
        self.pointer = Some(at);
        self.point_at(self.spot_at(at, cx), window, cx);
    }

    /// The name of the highlighted item, and the open submenu.
    #[cfg(test)]
    pub(super) fn for_tests(&self) -> (Option<String>, Option<Entity<Self>>) {
        let name = self.highlighted.and_then(|spot| self.item(spot));
        (
            name.map(|item| item.name.to_string()),
            self.submenu.as_ref().map(|open| open.menu.clone()),
        )
    }

    // Submenus and choosing

    fn open_submenu(
        &mut self,
        at: Spot,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.submenu.as_ref().filter(|open| open.at == at) {
            // The pointer had opened it, and now a key goes in.
            if by_keyboard {
                open.menu.update(cx, |menu, cx| {
                    menu.by_keyboard = true;
                    menu.step(None, 1, window, cx);
                    window.focus(&menu.focus_handle, cx);
                });
            }
            return;
        }
        let Some(item) = self.item(at).filter(|item| !item.disabled) else {
            return;
        };
        let name = item.name.clone();
        let menu = match &item.kind {
            MenuItemKind::Submenu(entries) => {
                let mut entries = tidy(entries.clone());
                if entries.is_empty() {
                    entries = note("empty", "Nothing here");
                }
                cx.new(|cx| Self::new(name, entries, cx))
            }
            MenuItemKind::LazySubmenu(load) => {
                let entries = load.clone()(window, cx);
                cx.new(|cx| {
                    let mut menu = Self::new(name, Vec::new(), cx);
                    menu.load(entries, window, cx);
                    menu
                })
            }
            _ => return,
        };
        menu.update(cx, |menu, _| {
            menu.is_submenu = true;
            menu.by_keyboard = by_keyboard;
            if by_keyboard && menu.loading.is_none() {
                menu.highlighted = menu.next_from(None, 1);
            }
        });
        let events = cx.subscribe_in(&menu, window, |parent, _, event, window, cx| match event {
            SubmenuEvent::Back => parent.close_submenu(window, cx),
            SubmenuEvent::Entered => parent.entered_submenu(cx),
            SubmenuEvent::Chosen(choose) => parent.finish(choose.clone(), window, cx),
        });
        if by_keyboard {
            let focus = menu.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
        }
        self.resting = None;
        self.opened += 1;
        self.aim = Aim::default();
        if let Some(at) = self.pointer {
            self.aim.on_owner(at);
        }
        self.submenu = Some(Submenu {
            at,
            menu,
            serial: self.opened,
            by_keyboard,
            _events: events,
        });
        cx.notify();
    }

    fn entered_submenu(&mut self, cx: &mut Context<Self>) {
        self.resting = None;
        // The next move in this menu is a new one, wherever the pointer comes back.
        self.pointer = None;
        self.highlighted = self.submenu.as_ref().map(|submenu| submenu.at);
        cx.notify();
        if self.is_submenu {
            cx.emit(SubmenuEvent::Entered);
        }
    }

    fn close_submenu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submenu.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// The pointer went back to the menu that opened this one. Nothing in here is meant any more.
    fn left_for_parent(&mut self, cx: &mut Context<Self>) {
        self.resting = None;
        self.submenu = None;
        if self.highlighted.take().is_some() {
            cx.notify();
        }
    }

    fn choose(
        &mut self,
        spot: Spot,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.item(spot).filter(|item| !item.disabled) else {
            return;
        };
        if item.kind.is_submenu() {
            if self.submenu.as_ref().is_some_and(|open| open.at != spot) {
                self.close_submenu(window, cx);
            }
            self.highlighted = Some(spot);
            self.open_submenu(spot, by_keyboard, window, cx);
            return;
        }
        let choose = item.choose.clone();
        self.finish(choose, window, cx);
    }

    fn finish(&mut self, choose: Option<Choose>, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_submenu {
            cx.emit(SubmenuEvent::Chosen(choose));
            return;
        }
        // Who shows the menu takes it away and gives the keyboard back when it handles this event. What was chosen runs
        // after that, so that its action starts from where the person was.
        cx.emit(DismissEvent);
        if let Some(choose) = choose {
            window.defer(cx, move |window, cx| choose(window, cx));
        }
    }

    // Drawing

    fn columns(&self, window: &Window, cx: &App) -> Columns {
        let fonts = &cx.theme().fonts;
        let mut columns = Columns {
            marks: false,
            icons: false,
            shortcut: px(0.),
        };
        for entry in &self.entries {
            let MenuEntry::Item(item) = entry else {
                continue;
            };
            columns.icons |= item.icon.is_some();
            columns.marks |= matches!(item.kind, MenuItemKind::Check(_) | MenuItemKind::Radio(_));
            if let Some(shortcut) = &item.shortcut {
                columns.shortcut = columns
                    .shortcut
                    .max(list_text_width(shortcut, fonts, window));
            }
        }
        columns
    }

    /// What every item has in common, however it is laid out: who it is and what a click does. All of the line takes the
    /// pointer, not only the shape that lights up in it.
    fn render_control(
        &self,
        spot: Spot,
        position: usize,
        item: &MenuItem,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let choices = self.look == MenuLook::Choices;
        let (role, toggled, selected) = match item.kind {
            MenuItemKind::Radio(on) if choices => (Role::ListBoxOption, None, Some(on)),
            _ if choices => (Role::ListBoxOption, None, None),
            MenuItemKind::Check(on) => (Role::MenuItemCheckBox, Some(on), None),
            MenuItemKind::Radio(on) => (Role::MenuItemRadio, Some(on), None),
            _ => (Role::MenuItem, None, None),
        };
        let id = SharedString::from(format!("menu.{}", item.id));
        div()
            .control(id.clone(), role, item.name.clone())
            .aria_position_in_set(position)
            .group(ITEM_GROUP)
            .flex()
            .flex_none()
            .py(metrics::MENU_ITEM_MARGIN_Y)
            // One for each window: the item in the menu that has the keyboard, not the ones that lead to it.
            .when(self.has_keyboard && self.highlighted == Some(spot), |row| {
                row.aria_active_descendant()
            })
            .when(item.disabled, |row| row.aria_disabled(true))
            .when_some(toggled, |row, on| row.aria_toggled(Toggled::from(on)))
            .when_some(selected, |row, on| row.aria_selected(on))
            .when_some(item.shortcut.clone(), |row, keys| {
                row.aria_keyshortcuts(keys)
            })
            .when(item.kind.is_submenu(), |row| {
                row.aria_expanded(self.submenu.as_ref().is_some_and(|open| open.at == spot))
            })
            .when_some(
                item.disabled_reason.clone().filter(|_| item.disabled),
                |row, reason| {
                    row.aria_description(reason.clone()).tooltip_text(
                        id,
                        reason,
                        TooltipPlacement::Below,
                    )
                },
            )
            .on_click(cx.listener(move |menu, event, window, cx| {
                let by_keyboard = matches!(event, ClickEvent::Keyboard(_));
                menu.choose(spot, by_keyboard, window, cx);
            }))
    }

    /// The shape in an item, which shows where the pointer or the keyboard is.
    fn shape(&self, spot: Option<Spot>, item: &MenuItem, cx: &App) -> Stateful<Div> {
        let colors = cx.theme().colors;
        let marked =
            self.look == MenuLook::Choices && matches!(item.kind, MenuItemKind::Radio(true));
        // The pointer passes a greyed out item by. The keyboard stops at it, so that it can be read.
        let lit = spot.is_some() && self.highlighted == spot && !(item.disabled && self.by_pointer);
        div()
            .id("shape")
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(match item {
                _ if item.disabled => colors.text_fill_color_disabled,
                _ if item.danger => colors.system_fill_color_critical,
                _ => colors.text_fill_color_primary,
            })
            .when(lit || marked, |shape| {
                shape.bg(colors.subtle_fill_color_secondary)
            })
            .when(spot.is_some() && !item.disabled, |shape| {
                shape.group_active(ITEM_GROUP, |style| {
                    style.bg(colors.subtle_fill_color_tertiary)
                })
            })
            .when(marked, |shape| {
                shape.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(metrics::MENU_CHOICE_BAR_WIDTH)
                                .h(metrics::ICON_SIZE)
                                .rounded(metrics::MENU_CHOICE_BAR_WIDTH / 2.)
                                .bg(colors.accent_fill_color_default),
                        ),
                )
            })
    }

    /// What an item on a line of its own shows. Without a `spot` it is only there to be measured.
    fn content(
        &self,
        spot: Option<Spot>,
        item: &MenuItem,
        columns: Columns,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let quiet = if item.disabled {
            colors.text_fill_color_disabled
        } else {
            colors.text_fill_color_secondary
        };
        // The slot is there with or without something in it, so that all names start at the same place.
        let slot = |icon: Option<Icon>| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(metrics::ICON_SIZE)
                .children(icon)
        };
        let mark = match item.kind {
            MenuItemKind::Check(true) => Some(IconName::Check),
            MenuItemKind::Radio(true) => Some(IconName::Radio),
            _ => None,
        }
        .map(|mark| Icon::new(mark).size(metrics::ICON_SIZE));
        let icon = item.icon.clone().map(|icon| {
            let picture = matches!(icon, IconSource::Image(_));
            slot(Some(Icon::new(icon).size(item.icon_size)))
                .when(picture && item.disabled, |slot| slot.opacity(0.4))
        });
        let name = div()
            .flex_1()
            .min_w_0()
            .child(Label::new(item.name.clone()));

        if self.look == MenuLook::Choices {
            return self
                .shape(spot, item, cx)
                .gap(metrics::SPACE_S)
                .pl(metrics::SPACE_M)
                .pr(metrics::SPACE_M)
                .type_body(&theme.fonts)
                .children(icon)
                .child(name);
        }
        self.shape(spot, item, cx)
            .gap(metrics::SPACE_M)
            .px(metrics::MENU_ITEM_PADDING)
            .type_body(&theme.fonts)
            .when(columns.marks, |row| row.child(slot(mark)))
            .when(columns.icons, |row| {
                row.child(icon.unwrap_or_else(|| slot(None)))
            })
            .child(name)
            .when(columns.shortcut > px(0.), |row| {
                row.child(
                    div()
                        .flex_none()
                        // The gap of the row is a part of the space before a shortcut.
                        .ml(metrics::MENU_SHORTCUT_GAP - metrics::SPACE_M)
                        .min_w(columns.shortcut)
                        .type_list(&theme.fonts)
                        .text_color(quiet)
                        .children(item.shortcut.clone()),
                )
            })
            .when(item.kind.is_submenu(), |row| {
                row.child(Icon::new(IconName::ChevronRight).color(quiet))
            })
    }

    /// The verbs of a file's menu. They share the width of the menu, and the names below them stay whole.
    fn render_icon_row(
        &self,
        line: usize,
        position: usize,
        items: &[MenuItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let row: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(column, item)| {
                let spot = Spot { line, column };
                let shape = self
                    .shape(Some(spot), item, cx)
                    .flex_col()
                    .justify_center()
                    .gap(px(5.))
                    .h(metrics::MENU_VERB_HEIGHT)
                    .px(metrics::SPACE_S)
                    .type_list(&theme.fonts)
                    .children(
                        item.icon
                            .clone()
                            .map(|icon| Icon::new(icon).size(item.icon_size)),
                    )
                    .child(div().whitespace_nowrap().child(item.name.clone()));
                self.render_control(spot, position + column, item, cx)
                    .flex_1()
                    .child(shape)
            })
            .collect();
        div()
            .flex()
            .flex_none()
            .px(metrics::MENU_ITEM_MARGIN_X)
            .children(row)
            .into_any_element()
    }

    /// `position` counts the items, from 1.
    fn render_line(
        &self,
        line: usize,
        position: usize,
        columns: Columns,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        match &self.entries[line] {
            MenuEntry::Item(item) => {
                let spot = Spot::line(line);
                let content = self.content(Some(spot), item, columns, cx);
                self.render_control(spot, position, item, cx)
                    .h(self.look.item_height(&theme.sizes))
                    .px(metrics::MENU_ITEM_MARGIN_X)
                    .child(content)
                    .into_any_element()
            }
            MenuEntry::IconRow(items) => self.render_icon_row(line, position, items, cx),
            MenuEntry::Separator => div()
                .flex_none()
                .h(metrics::STROKE_WIDTH)
                .my(metrics::MENU_SEPARATOR_MARGIN)
                .bg(theme.colors.divider_stroke_color_default)
                .into_any_element(),
        }
    }

    /// In a menu that is higher than the window only some lines are drawn, and they are not always the widest. These take
    /// no height and give the menu its width, so that it stays the same while it scrolls.
    fn render_ruler(&self, columns: Columns, cx: &App) -> impl IntoElement + use<> {
        const CANDIDATES: usize = 6;
        let mut widest: Vec<&MenuItem> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => Some(item),
                _ => None,
            })
            .collect();
        let length = |item: &&MenuItem| std::cmp::Reverse(item.name.chars().count());
        if widest.len() > CANDIDATES {
            widest.select_nth_unstable_by_key(CANDIDATES, length);
            widest.truncate(CANDIDATES);
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h_0()
            .overflow_hidden()
            .px(metrics::MENU_ITEM_MARGIN_X)
            .children(widest.into_iter().enumerate().map(|(index, item)| {
                div()
                    .id(("ruler", index))
                    .child(self.content(None, item, columns, cx))
            }))
    }

    /// The submenu beside its item: to the right, or to the left when there is no room.
    fn render_submenu(&self, open: &Submenu, lines: &Lines, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let inside = self.inside.bounds();
        let extent = lines.extent(open.at.line);
        let row = Bounds::new(
            point(inside.left(), inside.top() + extent.start - self.scrolled()),
            size(inside.size.width, extent.end - extent.start),
        );
        let menu = div()
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .child(open.menu.clone());
        let shadow = Elevation::Flyout.shadows(theme.mode);
        let menu = if open.by_keyboard {
            menu.shadow(shadow).into_any_element()
        } else {
            motion::fade_in(
                ("submenu", open.serial),
                motion::DURATION_MENU_IN,
                Side::Above,
                TRAVEL,
                shadow,
                menu,
            )
        };
        anchored()
            .attach(row, Anchor::TopRight)
            .anchor(Anchor::TopLeft)
            .offset(point(-metrics::MENU_SUBMENU_OVERLAP, px(0.)))
            .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
            .child(menu)
    }
}

/// How much of the menu shows: all of it, or as much as the window has room for.
fn view_height(lines: &Lines, window: &Window) -> Pixels {
    let room = window.viewport_size().height
        - metrics::OVERLAY_WINDOW_MARGIN * 2.
        - metrics::STROKE_WIDTH * 2.;
    lines.height().min(room.max(px(0.)))
}

/// A line that says something about the menu and can't be chosen.
fn note(id: &'static str, text: &'static str) -> Vec<MenuEntry> {
    vec![MenuItem::new(id, text).disabled(true).into()]
}

/// Whether the name starts with these letters, which are lower case.
pub(crate) fn starts_with(name: &str, letters: &str) -> bool {
    let mut name = name.chars().flat_map(char::to_lowercase);
    letters.chars().all(|letter| name.next() == Some(letter))
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let lines = self.lines(cx);
        let view = view_height(&lines, window);
        let scrolls = lines.height() > view;
        let scrolled = match self.reveal.take() {
            Some(line) => {
                let to = lines.reveal(line, self.scrolled(), view);
                self.scroll.set_offset(point(px(0.), -to));
                to
            }
            None => lines.limit(self.scrolled(), view),
        };
        // A menu that opens under the pointer must not take the highlight from the keyboard.
        if self.pointer.is_none() && self.by_keyboard {
            self.pointer = Some(window.mouse_position());
        }

        self.has_keyboard = self.focus_handle.is_focused(window);
        let columns = self.columns(window, cx);
        let drawn: Range<usize> = lines.visible(scrolled, view);
        let above = lines.extent(drawn.start).start - metrics::MENU_ITEM_MARGIN_Y;
        let below = lines.height() - metrics::MENU_ITEM_MARGIN_Y - lines.extent(drawn.end).start;
        let ruler = scrolls.then(|| self.render_ruler(columns, cx));
        let space = |height: Pixels| div().flex_none().h(height);
        let count = |entries: &[MenuEntry]| -> usize {
            entries.iter().map(|entry| entry.items().len()).sum()
        };
        let mut position = count(&self.entries[..drawn.start]) + 1;
        let rows: Vec<_> = drawn
            .map(|line| {
                let row = self.render_line(line, position, columns, cx);
                position += self.items(line).len();
                row
            })
            .collect();
        let submenu = self
            .submenu
            .as_ref()
            .map(|open| self.render_submenu(open, &lines, cx));
        let id = if self.is_submenu { "menu.sub" } else { "menu" };

        div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(Self::on_menu_key))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .control(
                        id,
                        match self.look {
                            MenuLook::Commands => Role::Menu,
                            MenuLook::Choices => Role::ListBox,
                        },
                        self.name.clone(),
                    )
                    .aria_size_of_set(count(&self.entries))
                    .track_focus(&self.focus_handle)
                    .occlude()
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    // A key must not count as the pointer leaving: the arrows go on from the item under it.
                    .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(|menu, hovered, _, cx| menu.on_hover(*hovered, cx)))
                    .relative()
                    .min_w(self.min_width)
                    .max_w(metrics::MENU_MAX_WIDTH.max(self.min_width))
                    .rounded(metrics::OVERLAY_CORNER_RADIUS)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_1()
                    .border_color(colors.surface_stroke_color_flyout)
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}.lines")))
                            .flex()
                            .flex_col()
                            .h(view)
                            .py(metrics::MENU_ITEM_MARGIN_Y)
                            .when(scrolls, |list| {
                                // The bar has a lane of its own beside the names.
                                list.pr(metrics::SCROLLBAR_LANE - metrics::MENU_ITEM_MARGIN_X)
                            })
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .on_scroll(cx.listener(|_, _, window, cx| {
                                // After the list has moved.
                                cx.defer_in(window, Self::on_scrolled);
                            }))
                            .children(ruler)
                            .child(space(above))
                            .children(rows)
                            .child(space(below)),
                    )
                    .when(scrolls, |menu| {
                        menu.child(Scrollbar::vertical(
                            SharedString::from(format!("{id}.scrollbar")),
                            &self.scroll,
                        ))
                    })
                    .probe_bounds(&self.inside),
            )
            .children(submenu)
    }
}
