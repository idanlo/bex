use std::{rc::Rc, time::Duration};

use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, Elevation,
    ElevationExt as _, Icon, IconName, IconSource, Label, TypeExt as _, metrics,
};
use gpui::{
    Anchor, App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, Toggled, Window, anchored, div, point, prelude::FluentBuilder as _, px,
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
const SUBMENU_DELAY: Duration = Duration::from_millis(250);

type Choose = Rc<dyn Fn(&mut Window, &mut App)>;

/// A line of a menu.
#[derive(Clone)]
pub enum MenuEntry {
    /// Something to choose.
    Item(MenuItem),
    /// A line between groups.
    Separator,
}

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
}

/// Something to choose in a menu.
#[derive(Clone)]
pub struct MenuItem {
    id: SharedString,
    name: SharedString,
    icon: Option<IconSource>,
    shortcut: Option<SharedString>,
    disabled: bool,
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
            shortcut: None,
            disabled: false,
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
        let mut item = Self::new(last, command.name.clone());
        item.icon = command.icon.map(Into::into);
        item.shortcut = command.shortcut();
        item.disabled = !command.is_enabled(scope, cx);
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
        self.icon = Some(icon.into());
        self
    }

    /// Shows a key at the right: "Ctrl+Z".
    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Greys the item out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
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

/// A submenu tells its parent what happened in it.
enum SubmenuEvent {
    /// Left or Esc: back to the parent.
    Back,
    /// An item was chosen.
    Chosen(Option<Choose>),
}

struct Submenu {
    index: usize,
    menu: Entity<Menu>,
    _events: Subscription,
}

/// The view of a menu. Use [`show_menu`].
pub struct Menu {
    name: SharedString,
    entries: Vec<MenuEntry>,
    /// Where each entry was drawn, to put submenus beside them.
    bounds: Vec<BoundsProbe>,
    /// The highlighted entry, by pointer or keyboard.
    highlighted: Option<usize>,
    submenu: Option<Submenu>,
    is_submenu: bool,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    hover: Option<Task<()>>,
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
            bounds: entries.iter().map(|_| BoundsProbe::new()).collect(),
            entries,
            highlighted: None,
            submenu: None,
            is_submenu,
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            hover: None,
        };
        if highlight_first {
            menu.highlighted = menu.next_from(None, 1);
        }
        menu
    }

    fn item(&self, index: usize) -> Option<&MenuItem> {
        match self.entries.get(index)? {
            MenuEntry::Item(item) => Some(item),
            MenuEntry::Separator => None,
        }
    }

    /// The next entry that can be highlighted, going around at the ends. Disabled items can be: a screen reader has to be
    /// able to read them, and Windows does it too.
    fn next_from(&self, from: Option<usize>, step: isize) -> Option<usize> {
        let count = self.entries.len() as isize;
        let mut index = match from {
            Some(index) => index as isize,
            None if step > 0 => -1,
            None => count,
        };
        for _ in 0..count {
            index = (index + step).rem_euclid(count);
            if self.item(index as usize).is_some() {
                return Some(index as usize);
            }
        }
        None
    }

    fn highlight(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if let Some(index) = index {
            self.scroll.scroll_to_item(index);
        }
        self.highlighted = index;
        cx.notify();
    }

    fn open_submenu(
        &mut self,
        index: usize,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .submenu
            .as_ref()
            .is_some_and(|submenu| submenu.index == index)
        {
            return;
        }
        let Some(item) = self.item(index).filter(|item| !item.disabled) else {
            return;
        };
        let MenuItemKind::Submenu(entries) = &item.kind else {
            return;
        };
        let (name, entries) = (item.name.clone(), entries.clone());
        let menu = cx.new(|cx| Menu::new(name, entries, by_keyboard, true, cx));
        let events = cx.subscribe_in(&menu, window, |parent, _, event, window, cx| match event {
            SubmenuEvent::Back => parent.close_submenu(window, cx),
            SubmenuEvent::Chosen(choose) => parent.finish(choose.clone(), window, cx),
        });
        if by_keyboard {
            let focus = menu.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
        }
        self.submenu = Some(Submenu {
            index,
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
        index: usize,
        by_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.item(index).filter(|item| !item.disabled) else {
            return;
        };
        if matches!(item.kind, MenuItemKind::Submenu(_)) {
            self.open_submenu(index, by_keyboard, window, cx);
            return;
        }
        let choose = item.choose.clone();
        if self.is_submenu {
            cx.emit(SubmenuEvent::Chosen(choose));
        } else {
            self.finish(choose, window, cx);
        }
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

    fn hovered(
        &mut self,
        index: usize,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            // With a submenu open its item stays lit, so that it is clear where the submenu belongs.
            if self.highlighted == Some(index) && self.submenu.is_none() {
                self.highlighted = None;
                self.hover = None;
                cx.notify();
            }
            return;
        }
        self.highlighted = Some(index);
        cx.notify();
        let opens = self
            .item(index)
            .is_some_and(|item| matches!(item.kind, MenuItemKind::Submenu(_)));
        if !opens && self.submenu.is_none() {
            self.hover = None;
            return;
        }
        self.hover = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SUBMENU_DELAY).await;
            this.update_in(cx, |menu, window, cx| {
                if menu.highlighted != Some(index) {
                    return;
                }
                if menu
                    .submenu
                    .as_ref()
                    .is_some_and(|submenu| submenu.index != index)
                {
                    menu.close_submenu(window, cx);
                }
                menu.open_submenu(index, false, window, cx);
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
        let matches: Vec<usize> = (0..self.entries.len())
            .filter(|index| {
                self.item(*index).is_some_and(|item| {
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
                let next = several
                    .iter()
                    .find(|index| self.highlighted.is_none_or(|current| **index > current))
                    .unwrap_or(&several[0]);
                self.highlight(Some(*next), cx);
            }
        }
    }

    fn render_item(
        &self,
        index: usize,
        item: &MenuItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let highlighted = self.highlighted == Some(index);
        let (role, toggled) = match item.kind {
            MenuItemKind::Check(on) => (Role::MenuItemCheckBox, Some(on)),
            MenuItemKind::Radio(on) => (Role::MenuItemRadio, Some(on)),
            _ => (Role::MenuItem, None),
        };
        let mark = match item.kind {
            MenuItemKind::Check(true) => Some(IconName::Check.into()),
            MenuItemKind::Radio(true) => Some(IconName::Radio.into()),
            _ => item.icon.clone(),
        };
        let is_submenu = matches!(item.kind, MenuItemKind::Submenu(_));
        let quiet = if item.disabled {
            colors.text_fill_color_disabled
        } else {
            colors.text_fill_color_secondary
        };
        div()
            .control(format!("menu.{}", item.id), role, item.name.clone())
            .flex()
            .flex_none()
            .items_center()
            .h(px(28.))
            .mx(px(4.))
            .my(px(2.))
            .px(px(10.))
            .gap(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .type_body(&theme.fonts)
            .text_color(if item.disabled {
                colors.text_fill_color_disabled
            } else {
                colors.text_fill_color_primary
            })
            .when(highlighted, |row| {
                row.bg(colors.subtle_fill_color_secondary)
                    .aria_active_descendant()
            })
            .when(!item.disabled, |row| {
                row.active(|style| style.bg(colors.subtle_fill_color_tertiary))
            })
            .when(item.disabled, |row| row.aria_disabled(true))
            .when_some(toggled, |row, on| row.aria_toggled(Toggled::from(on)))
            .when_some(item.shortcut.clone(), |row, keys| {
                row.aria_keyshortcuts(keys)
            })
            .when(is_submenu, |row| {
                row.aria_expanded(
                    self.submenu
                        .as_ref()
                        .is_some_and(|submenu| submenu.index == index),
                )
            })
            .child(
                // The slot is there with or without an icon, so that all names start at the same place.
                div()
                    .flex_none()
                    .size(metrics::ICON_SIZE)
                    .when_some(mark, |slot, icon: IconSource| {
                        slot.child(Icon::new(icon).size(metrics::ICON_SIZE))
                    }),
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
                        .pl(metrics::SPACE_M)
                        .type_list(&theme.fonts)
                        .text_color(quiet)
                        .child(keys),
                )
            })
            .when(is_submenu, |row| {
                row.child(Icon::new(IconName::ChevronRight).color(quiet))
            })
            .probe_bounds(&self.bounds[index])
            .on_hover(cx.listener(move |menu, hovered, window, cx| {
                menu.hovered(index, *hovered, window, cx);
            }))
            .on_click(cx.listener(move |menu, _, window, cx| {
                menu.choose(index, false, window, cx);
            }))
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
            .map(|(index, entry)| match entry {
                MenuEntry::Item(item) => self.render_item(index, item, cx).into_any_element(),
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
            .map(|submenu| (self.bounds[submenu.index].bounds(), submenu.menu.clone()));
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
                if let Some(index) = menu.highlighted {
                    menu.open_submenu(index, true, window, cx);
                }
            }))
            .on_action(cx.listener(|menu, _: &MoveLeft, _, cx| {
                if menu.is_submenu {
                    cx.emit(SubmenuEvent::Back);
                }
            }))
            .on_action(cx.listener(|menu, _: &Activate, window, cx| {
                if let Some(index) = menu.highlighted {
                    menu.choose(index, true, window, cx);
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
                    .py(px(2.))
                    .min_w(metrics::MENU_MIN_WIDTH)
                    .max_w(metrics::MENU_MAX_WIDTH)
                    .max_h(height)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .rounded(metrics::OVERLAY_CORNER_RADIUS)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_1()
                    .border_color(colors.surface_stroke_color_flyout)
                    .elevation(Elevation::Flyout, &theme)
                    .children(rows),
            )
            .when_some(submenu, |menu, (row, submenu)| {
                menu.child(
                    anchored()
                        .attach(row, Anchor::TopRight)
                        .anchor(Anchor::TopLeft)
                        // Its first item lines up with the item that opened it.
                        .offset(point(px(2.), px(-5.)))
                        .snap_to_window_with_margin(metrics::OVERLAY_WINDOW_MARGIN)
                        .child(submenu),
                )
            })
    }
}
