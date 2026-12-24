use std::{rc::Rc, time::Duration};

use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Elevation,
    ElevationExt as _, Icon, IconName, IconSource, Label, TooltipExt as _, TooltipPlacement,
    TypeExt as _, metrics,
};
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Bounds, Context, DismissEvent, Div, Entity,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Render, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Toggled, Window, anchored,
    div, point, prelude::FluentBuilder as _, px,
};

use super::{OverlayId, OverlayMotion, OverlayOptions, Placement, show_overlay};
use crate::{
    Command, CommandScope,
    actions::{Activate, Dismiss, MoveDown, MoveFirst, MoveLast, MoveLeft, MoveRight, MoveUp},
    context,
    workbench::Workbench,
};

/// How long the pointer rests on an item before its submenu opens or another one closes. Moving diagonally from an item
/// into its submenu crosses other items; without the pause the submenu would vanish under way.
const SUBMENU_DELAY: Duration = Duration::from_millis(200);

type Choose = Rc<dyn Fn(&mut Window, &mut App)>;

/// A line of a menu.
#[derive(Clone)]
pub enum MenuEntry {
    /// Something to choose.
    Item(MenuItem),
    /// Items side by side, each with its icon above its name: Cut, Copy, Rename, Share and Delete at the top of a file's
    /// menu. Each needs an icon.
    IconRow(Vec<MenuItem>),
    /// A line between groups.
    Separator,
}

/// Reads the entries of a submenu. It runs when the submenu opens.
pub type LazyEntries = Rc<dyn Fn(&mut Window, &mut App) -> Task<Vec<MenuEntry>>>;

/// What kind of thing a [`MenuItem`] is.
#[derive(Clone)]
pub enum MenuItemKind {
    /// Does something.
    Action,
    /// Is on or off.
    Check(bool),
    /// Is one choice of several; `true` is the current one.
    Radio(bool),
    /// Opens more items.
    Submenu(Vec<MenuEntry>),
    /// Opens items that have to be looked up first, such as "Open with". The submenu opens at once and says "Loading…"
    /// until they are there. Nothing is asked before the person opens it.
    LazySubmenu(LazyEntries),
}

impl MenuItemKind {
    fn is_submenu(&self) -> bool {
        matches!(self, Self::Submenu(_) | Self::LazySubmenu(_))
    }
}

/// Something to choose in a menu.
#[derive(Clone)]
pub struct MenuItem {
    id: SharedString,
    name: SharedString,
    icon: Option<IconSource>,
    icon_size: Option<Pixels>,
    shortcut: Option<SharedString>,
    disabled: bool,
    disabled_reason: Option<SharedString>,
    kind: MenuItemKind,
    choose: Option<Choose>,
}

impl MenuItem {
    /// An item that does something. Its automation id is `menu.` and `id`.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            icon: None,
            icon_size: None,
            shortcut: None,
            disabled: false,
            disabled_reason: None,
            kind: MenuItemKind::Action,
            choose: None,
        }
    }

    /// A registered command as a menu item: name, icon, key, whether it is possible, and what it does.
    ///
    /// `None` when nobody registered the id.
    pub fn command(id: &str, scope: &CommandScope, cx: &App) -> Option<Self> {
        let command = Command::find(id, cx)?;
        let last = command
            .automation_id
            .rsplit('.')
            .next()
            .unwrap_or(id)
            .to_owned();
        let mut item = Self::new(last, command.name_now(scope, cx));
        if let Some(icon) = command.icon {
            item = item.icon(icon);
        }
        item.shortcut = command.shortcut();
        let availability = command.availability(scope, cx);
        item.disabled = !availability.is_enabled();
        item.disabled_reason = availability.reason();
        if let Some(on) = command.is_toggled(scope, cx) {
            item.kind = MenuItemKind::Check(on);
        }
        item.choose = Some(Rc::new(move |window, cx| {
            Workbench::run(command.action(), window, cx);
        }));
        Some(item)
    }

    /// Sets the icon.
    pub fn icon(mut self, icon: impl Into<IconSource>) -> Self {
        let icon = icon.into();
        // Its drawing fills the whole glyph, where others have air around them. At the size of its neighbours it would
        // look like the most important item of the menu.
        self.icon_size = matches!(icon, IconSource::Glyph(IconName::Close))
            .then_some(metrics::DISMISS_GLYPH_SIZE);
        self.icon = Some(icon);
        self
    }

    /// Shows a key at the right: "Ctrl+Z", from [`crate::keymap::shortcut`].
    pub fn shortcut(mut self, shortcut: Option<impl Into<SharedString>>) -> Self {
        self.shortcut = shortcut.map(Into::into);
        self
    }

    /// Greys the item out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Says in a sentence why the item is greyed out, in its tooltip and to a screen reader: "Windows uses this file."
    pub fn disabled_because(mut self, reason: impl Into<SharedString>) -> Self {
        self.disabled = true;
        self.disabled_reason = Some(reason.into());
        self
    }

    /// Makes it a check, a choice or a submenu.
    pub fn kind(mut self, kind: MenuItemKind) -> Self {
        self.kind = kind;
        self
    }

    /// What it does. It runs after the menu is gone and the keyboard is back where it was.
    pub fn on_choose(mut self, choose: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.choose = Some(Rc::new(choose));
        self
    }

    /// The part of the automation id after `menu.`.
    pub fn id(&self) -> &SharedString {
        &self.id
    }

    /// The text.
    pub fn name(&self) -> &SharedString {
        &self.name
    }

    fn render_icon(&self, icon: IconSource) -> Icon {
        Icon::new(icon).size(self.icon_size.unwrap_or(metrics::ICON_SIZE))
    }
}

impl From<MenuItem> for MenuEntry {
    fn from(item: MenuItem) -> Self {
        Self::Item(item)
    }
}

/// Where a menu opens and how.
#[derive(Clone, Debug)]
pub struct MenuOptions {
    /// Its accessible name: the button's name, or "Context menu".
    pub name: SharedString,
    /// Under a button or at the pointer.
    pub placement: Placement,
    /// It was opened with a key: no animation, and the first item is highlighted.
    pub by_keyboard: bool,
}

/// Opens a menu. Without entries nothing opens.
pub fn show_menu(
    entries: Vec<MenuEntry>,
    options: MenuOptions,
    window: &mut Window,
    cx: &mut App,
) -> Option<OverlayId> {
    if entries.is_empty() {
        return None;
    }
    let menu = cx.new(|cx| Menu::new(options.name, entries, options.by_keyboard, false, cx));
    let motion = if options.by_keyboard {
        OverlayMotion::None
    } else {
        OverlayMotion::Menu
    };
    Some(show_overlay(
        menu,
        OverlayOptions::flyout(options.placement, motion),
        window,
        cx,
    ))
}

/// Opens the list of a combo box: the current choice covers the box, as in Windows, so that a second click changes nothing.
pub(crate) fn show_choices(
    name: SharedString,
    choices: Vec<MenuItem>,
    current: usize,
    field: Bounds<Pixels>,
    by_keyboard: bool,
    window: &mut Window,
    cx: &mut App,
) -> OverlayId {
    let height = cx.theme().sizes.menu_item_height;
    let line = height + metrics::MENU_ITEM_MARGIN_Y * 2.;
    let above = metrics::STROKE_WIDTH + metrics::MENU_ITEM_MARGIN_Y * 2. + line * current as f32;
    let place = point(field.left(), field.center().y - height / 2. - above);
    let menu = cx.new(|cx| {
        let choices = choices.into_iter().map(MenuEntry::from).collect();
        let mut menu = Menu::new(name, choices, false, false, cx);
        menu.highlighted = Some(Spot::line(current));
        menu.min_width = field.size.width;
        menu
    });
    let motion = if by_keyboard {
        OverlayMotion::None
    } else {
        OverlayMotion::Menu
    };
    let options = OverlayOptions::flyout(Placement::At(place), motion);
    show_overlay(menu, options, window, cx)
}

/// A submenu tells its parent what happened in it.
enum SubmenuEvent {
    /// Left or Esc: back to the parent.
    Back,
    /// An item was chosen.
    Chosen(Option<Choose>),
}

/// Where an item is: its line, and its place in the line when that is an [`MenuEntry::IconRow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    _events: Subscription,
}

/// The view of a menu. Use [`show_menu`].
pub struct Menu {
    name: SharedString,
    entries: Vec<MenuEntry>,
    /// Where each line was drawn, to put submenus beside them.
    bounds: Vec<BoundsProbe>,
    /// The highlighted item, by pointer or keyboard.
    highlighted: Option<Spot>,
    submenu: Option<Submenu>,
    is_submenu: bool,
    min_width: Pixels,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    hover: Option<Task<()>>,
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
    fn new(
        name: SharedString,
        entries: Vec<MenuEntry>,
        highlight_first: bool,
        is_submenu: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut menu = Self {
            name,
            bounds: Vec::new(),
            entries: Vec::new(),
            highlighted: None,
            submenu: None,
            is_submenu,
            min_width: metrics::MENU_MIN_WIDTH,
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            hover: None,
            loading: None,
        };
        menu.set_entries(entries, highlight_first);
        menu
    }

    fn set_entries(&mut self, entries: Vec<MenuEntry>, highlight_first: bool) {
        self.bounds = entries.iter().map(|_| BoundsProbe::new()).collect();
        self.entries = entries;
        self.highlighted = highlight_first.then(|| self.next_from(None, 1)).flatten();
    }

    /// Shows a line that says so until the entries are there.
    fn load(
        &mut self,
        entries: Task<Vec<MenuEntry>>,
        highlight_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let note = |id: &'static str, text: &'static str| {
            vec![MenuItem::new(id, text).disabled(true).into()]
        };
        self.set_entries(note("loading", "Loading\u{2026}"), false);
        self.loading = Some(cx.spawn_in(window, async move |menu, cx| {
            let mut entries = entries.await;
            menu.update(cx, |menu, cx| {
                if entries.is_empty() {
                    entries = note("empty", "Nothing here");
                }
                menu.loading = None;
                menu.set_entries(entries, highlight_first);
                cx.notify();
            })
            .ok();
        }));
    }

    /// The items of a line.
    fn items(&self, line: usize) -> &[MenuItem] {
        match self.entries.get(line) {
            Some(MenuEntry::Item(item)) => std::slice::from_ref(item),
            Some(MenuEntry::IconRow(items)) => items,
            Some(MenuEntry::Separator) | None => &[],
        }
    }

    fn item(&self, spot: Spot) -> Option<&MenuItem> {
        self.items(spot.line).get(spot.column)
    }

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

    fn highlight(&mut self, spot: Option<Spot>, cx: &mut Context<Self>) {
        if let Some(spot) = spot {
            self.scroll.scroll_to_item(spot.line);
        }
        self.highlighted = spot;
        cx.notify();
    }

    /// Left and Right in a row of icons. Says whether the highlight is in one.
    fn step_in_row(&mut self, step: isize, cx: &mut Context<Self>) -> bool {
        let Some(spot) = self.highlighted else {
            return false;
        };
        let Some(MenuEntry::IconRow(items)) = self.entries.get(spot.line) else {
            return false;
        };
        let column = spot
            .column
            .saturating_add_signed(step)
            .min(items.len().saturating_sub(1));
        self.highlight(Some(Spot { column, ..spot }), cx);
        true
    }

    fn open_submenu(
        &mut self,
        at: Spot,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .submenu
            .as_ref()
            .is_some_and(|submenu| submenu.at == at)
        {
            return;
        }
        let Some(item) = self.item(at).filter(|item| !item.disabled) else {
            return;
        };
        let name = item.name.clone();
        let menu = match &item.kind {
            MenuItemKind::Submenu(entries) => {
                let entries = entries.clone();
                cx.new(|cx| Self::new(name, entries, by_keyboard, true, cx))
            }
            MenuItemKind::LazySubmenu(load) => {
                let entries = load.clone()(window, cx);
                cx.new(|cx| {
                    let mut menu = Self::new(name, Vec::new(), false, true, cx);
                    menu.load(entries, by_keyboard, window, cx);
                    menu
                })
            }
            _ => return,
        };
        let events = cx.subscribe_in(&menu, window, |parent, _, event, window, cx| match event {
            SubmenuEvent::Back => parent.close_submenu(window, cx),
            SubmenuEvent::Chosen(choose) => parent.finish(choose.clone(), window, cx),
        });
        if by_keyboard {
            let focus = menu.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
        }
        self.submenu = Some(Submenu {
            at,
            menu,
            _events: events,
        });
        cx.notify();
    }

    fn close_submenu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submenu.take().is_some() {
            window.focus(&self.focus_handle, cx);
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
        // The stack closes the menu and gives the keyboard back when it handles this event. What was chosen runs after
        // that, so that its action starts from where the person was.
        cx.emit(DismissEvent);
        if let Some(choose) = choose {
            window.defer(cx, move |window, cx| choose(window, cx));
        }
    }

    fn hovered(&mut self, spot: Spot, hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !hovered {
            // With a submenu open its item stays lit, so that it is clear where the submenu belongs.
            if self.highlighted == Some(spot) && self.submenu.is_none() {
                self.highlighted = None;
                self.hover = None;
                cx.notify();
            }
            return;
        }
        self.highlighted = Some(spot);
        cx.notify();
        let opens = self.item(spot).is_some_and(|item| item.kind.is_submenu());
        if !opens && self.submenu.is_none() {
            self.hover = None;
            return;
        }
        self.hover = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SUBMENU_DELAY).await;
            this.update_in(cx, |menu, window, cx| {
                if menu.highlighted != Some(spot) {
                    return;
                }
                if menu
                    .submenu
                    .as_ref()
                    .is_some_and(|submenu| submenu.at != spot)
                {
                    menu.close_submenu(window, cx);
                }
                menu.open_submenu(spot, false, window, cx);
            })
            .ok();
        }));
    }

    /// The first letter of a name chooses it. When several start with it, it goes from one to the next.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform {
            return;
        }
        let Some(letter) = keystroke
            .key_char
            .as_deref()
            .and_then(|text| text.chars().next())
        else {
            return;
        };
        let wanted: String = letter.to_lowercase().collect();
        let matches: Vec<Spot> = (0..self.entries.len())
            .flat_map(|line| (0..self.items(line).len()).map(move |column| Spot { line, column }))
            .filter(|spot| {
                self.item(*spot).is_some_and(|item| {
                    !item.disabled && item.name.to_lowercase().starts_with(&wanted)
                })
            })
            .collect();
        cx.stop_propagation();
        match matches.as_slice() {
            [] => {}
            [only] => {
                self.highlight(Some(*only), cx);
                self.choose(*only, true, window, cx);
            }
            several => {
                let place = |spot: Spot| (spot.line, spot.column);
                let next = several
                    .iter()
                    .find(|spot| {
                        self.highlighted
                            .is_none_or(|current| place(**spot) > place(current))
                    })
                    .unwrap_or(&several[0]);
                self.highlight(Some(*next), cx);
            }
        }
    }

    /// What every item has in common, however it is laid out.
    fn render_control(&self, spot: Spot, item: &MenuItem, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let colors = theme.colors;
        let (role, toggled) = match item.kind {
            MenuItemKind::Check(on) => (Role::MenuItemCheckBox, Some(on)),
            MenuItemKind::Radio(on) => (Role::MenuItemRadio, Some(on)),
            _ => (Role::MenuItem, None),
        };
        let id = SharedString::from(format!("menu.{}", item.id));
        div()
            .control(id.clone(), role, item.name.clone())
            .flex()
            .items_center()
            .my(metrics::MENU_ITEM_MARGIN_Y)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(if item.disabled {
                colors.text_fill_color_disabled
            } else {
                colors.text_fill_color_primary
            })
            .when(self.highlighted == Some(spot), |item| {
                item.bg(colors.subtle_fill_color_secondary)
                    .aria_active_descendant()
            })
            .when(!item.disabled, |item| {
                item.active(|style| style.bg(colors.subtle_fill_color_tertiary))
            })
            .when(item.disabled, |item| item.aria_disabled(true))
            .when_some(
                item.disabled_reason.clone().filter(|_| item.disabled),
                |item, reason| {
                    item.aria_description(reason.clone()).tooltip_text(
                        id,
                        reason,
                        TooltipPlacement::Below,
                    )
                },
            )
            .when_some(toggled, |item, on| item.aria_toggled(Toggled::from(on)))
            .when_some(item.shortcut.clone(), |item, keys| {
                item.aria_keyshortcuts(keys)
            })
            .on_hover(cx.listener(move |menu, hovered, window, cx| {
                menu.hovered(spot, *hovered, window, cx);
            }))
            .on_click(cx.listener(move |menu, _, window, cx| {
                menu.choose(spot, false, window, cx);
            }))
    }

    fn render_item(&self, line: usize, item: &MenuItem, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let spot = Spot::line(line);
        let mark = match item.kind {
            MenuItemKind::Check(true) => Some(Icon::new(IconName::Check).size(metrics::ICON_SIZE)),
            MenuItemKind::Radio(true) => Some(Icon::new(IconName::Radio).size(metrics::ICON_SIZE)),
            _ => item.icon.clone().map(|icon| item.render_icon(icon)),
        };
        let is_submenu = item.kind.is_submenu();
        let quiet = if item.disabled {
            colors.text_fill_color_disabled
        } else {
            colors.text_fill_color_secondary
        };
        self.render_control(spot, item, cx)
            .flex_none()
            .h(theme.sizes.menu_item_height - metrics::MENU_ITEM_MARGIN_Y * 2.)
            .mx(metrics::MENU_ITEM_MARGIN_X)
            .px(metrics::MENU_ITEM_PADDING)
            .gap(metrics::SPACE_M)
            .type_body(&theme.fonts)
            .when(is_submenu, |row| {
                row.aria_expanded(
                    self.submenu
                        .as_ref()
                        .is_some_and(|submenu| submenu.at == spot),
                )
            })
            .child(
                // The slot is there with or without an icon, so that all names start at the same place.
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(metrics::ICON_SIZE)
                    .children(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(item.name.clone())),
            )
            .when_some(item.shortcut.clone(), |row, keys| {
                row.child(
                    div()
                        .flex_none()
                        .pl(metrics::MENU_SHORTCUT_GAP - metrics::SPACE_M)
                        .type_list(&theme.fonts)
                        .text_color(quiet)
                        .child(keys),
                )
            })
            .when(is_submenu, |row| {
                row.child(Icon::new(IconName::ChevronRight).color(quiet))
            })
            .probe_bounds(&self.bounds[line])
            .into_any_element()
    }

    /// The verbs of a file's menu. They share the width of the menu, and the names below them stay whole.
    fn render_icon_row(
        &self,
        line: usize,
        items: &[MenuItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let row: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(column, item)| {
                self.render_control(Spot { line, column }, item, cx)
                    .flex_1()
                    .flex_col()
                    .justify_center()
                    .gap(px(5.))
                    .h(metrics::MENU_VERB_HEIGHT)
                    .px(metrics::SPACE_S)
                    .type_list(&theme.fonts)
                    .children(item.icon.clone().map(|icon| item.render_icon(icon)))
                    .child(div().whitespace_nowrap().child(item.name.clone()))
            })
            .collect();
        div()
            .flex()
            .flex_none()
            .mx(metrics::MENU_ITEM_MARGIN_X)
            .probe_bounds(&self.bounds[line])
            .children(row)
            .into_any_element()
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let rows: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .map(|(line, entry)| match entry {
                MenuEntry::Item(item) => self.render_item(line, item, cx),
                MenuEntry::IconRow(items) => self.render_icon_row(line, items, cx),
                MenuEntry::Separator => div()
                    .flex_none()
                    .h(metrics::STROKE_WIDTH)
                    .my(px(3.))
                    .bg(colors.divider_stroke_color_default)
                    .into_any_element(),
            })
            .collect();
        let height = window.viewport_size().height - metrics::OVERLAY_WINDOW_MARGIN * 2.;
        let submenu = self
            .submenu
            .as_ref()
            .map(|submenu| (self.bounds[submenu.at.line].bounds(), submenu.menu.clone()));
        let is_submenu = self.is_submenu;

        div()
            .key_context(context::MENU)
            .on_action(cx.listener(|menu, _: &MoveDown, _, cx| {
                menu.highlight(menu.next_from(menu.highlighted, 1), cx);
            }))
            .on_action(cx.listener(|menu, _: &MoveUp, _, cx| {
                menu.highlight(menu.next_from(menu.highlighted, -1), cx);
            }))
            .on_action(cx.listener(|menu, _: &MoveFirst, _, cx| {
                menu.highlight(menu.next_from(None, 1), cx);
            }))
            .on_action(cx.listener(|menu, _: &MoveLast, _, cx| {
                menu.highlight(menu.next_from(None, -1), cx);
            }))
            .on_action(cx.listener(|menu, _: &MoveRight, window, cx| {
                if !menu.step_in_row(1, cx)
                    && let Some(spot) = menu.highlighted
                {
                    menu.open_submenu(spot, true, window, cx);
                }
            }))
            .on_action(cx.listener(|menu, _: &MoveLeft, _, cx| {
                if !menu.step_in_row(-1, cx) && menu.is_submenu {
                    cx.emit(SubmenuEvent::Back);
                }
            }))
            .on_action(cx.listener(|menu, _: &Activate, window, cx| {
                if let Some(spot) = menu.highlighted {
                    menu.choose(spot, true, window, cx);
                }
            }))
            .on_action(cx.listener(move |_, _: &Dismiss, _, cx| {
                if is_submenu {
                    cx.emit(SubmenuEvent::Back);
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .control(
                        if is_submenu { "menu.sub" } else { "menu" },
                        Role::Menu,
                        self.name.clone(),
                    )
                    .track_focus(&self.focus_handle)
                    .occlude()
                    .flex()
                    .flex_col()
                    .py(metrics::MENU_ITEM_MARGIN_Y)
                    .min_w(self.min_width)
                    .max_w(metrics::MENU_MAX_WIDTH)
                    .max_h(height)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .rounded(metrics::OVERLAY_CORNER_RADIUS)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_1()
                    .border_color(colors.surface_stroke_color_flyout)
                    // The stack draws the shadow of the menu itself. It does not know about submenus.
                    .when(is_submenu, |menu| menu.elevation(Elevation::Flyout, &theme))
                    .children(rows),
            )
            .when_some(submenu, |menu, (row, submenu)| {
                menu.child(
                    anchored()
                        .attach(row, Anchor::TopRight)
                        .anchor(Anchor::TopLeft)
                        // Its first item lines up with the item that opened it.
                        .offset(point(metrics::MENU_ITEM_MARGIN_Y, px(-5.)))
                        .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                        .child(submenu),
                )
            })
    }
}
