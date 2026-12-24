//! Shows the menus of `bex-ui` in the overlay stack, and gives them what this crate knows: commands and keys.

pub use bex_ui::{LazyEntries, Menu, MenuEntry, MenuItem, MenuItemKind};

use bex_ui::{MenuCommands, MenuKey, MenuPlace};
use gpui::{App, AppContext as _, Div, Entity, InteractiveElement as _, SharedString, Window};

use super::{OverlayId, OverlayMotion, OverlayOptions, Placement, show_overlay};
use crate::{
    Command, CommandScope,
    actions::{Activate, MoveDown, MoveFirst, MoveLast, MoveLeft, MoveRight, MoveUp},
    workbench::Workbench,
};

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

/// Opens a menu. Nothing opens when there would be nothing in it: no entries, or only separators and rows without verbs.
pub fn show_menu(
    entries: Vec<MenuEntry>,
    options: MenuOptions,
    window: &mut Window,
    cx: &mut App,
) -> Option<OverlayId> {
    let menu = cx.new(|cx| Menu::new(options.name, entries, cx).by_keyboard(options.by_keyboard));
    if menu.read(cx).is_empty() {
        return None;
    }
    Some(open(menu, options.placement, window, cx))
}

fn open(menu: Entity<Menu>, placement: Placement, window: &mut Window, cx: &mut App) -> OverlayId {
    let motion = if menu.read(cx).is_by_keyboard() {
        OverlayMotion::None
    } else {
        OverlayMotion::Menu
    };
    show_overlay(menu, OverlayOptions::flyout(placement, motion), window, cx)
}

/// Shows the menus that `bex-ui` opens by itself: the choices of a dropdown.
pub(crate) fn present(menu: Entity<Menu>, place: MenuPlace, window: &mut Window, cx: &mut App) {
    let placement = match place {
        MenuPlace::Below(button) => Placement::Below(button),
        MenuPlace::At(pointer) => Placement::At(pointer),
        MenuPlace::Over(corner) => Placement::Over(corner),
    };
    open(menu, placement, window, cx);
}

/// The keys of an open menu are rows of the table in [`crate::keymap`], like all keys, and arrive as its movements. A
/// menu is in `bex-ui`, which does not know those.
pub(super) fn with_keys(around: Div) -> Div {
    fn send(key: MenuKey, window: &mut Window, cx: &mut App) {
        window.dispatch_action(Box::new(key), cx);
    }
    around
        .on_action(|_: &MoveUp, window, cx| send(MenuKey::Up, window, cx))
        .on_action(|_: &MoveDown, window, cx| send(MenuKey::Down, window, cx))
        .on_action(|_: &MoveLeft, window, cx| send(MenuKey::Left, window, cx))
        .on_action(|_: &MoveRight, window, cx| send(MenuKey::Right, window, cx))
        .on_action(|_: &MoveFirst, window, cx| send(MenuKey::First, window, cx))
        .on_action(|_: &MoveLast, window, cx| send(MenuKey::Last, window, cx))
        .on_action(|_: &Activate, window, cx| send(MenuKey::Choose, window, cx))
}

/// `MenuItem::command("edit.copy", scope, cx)`: a registered command as a menu item, with its name, icon and key, whether
/// it is possible now, and what it does.
impl MenuCommands for CommandScope {
    fn menu_item(&self, id: &str, cx: &App) -> Option<MenuItem> {
        let command = Command::find(id, cx)?;
        let last = command
            .automation_id
            .rsplit('.')
            .next()
            .unwrap_or(id)
            .to_owned();
        let availability = command.availability(self, cx);
        let mut item = MenuItem::new(last, command.name_now(self, cx))
            .shortcut(command.shortcut_now(self, cx))
            .disabled(!availability.is_enabled());
        if let Some(icon) = command.icon {
            item = item.icon(icon);
        }
        if let Some(reason) = availability.reason() {
            item = item.disabled_because(reason);
        }
        if let Some(on) = command.is_toggled(self, cx) {
            item = item.kind(MenuItemKind::Check(on));
        }
        Some(item.on_choose(move |window, cx| {
            Workbench::run(command.action(), window, cx);
        }))
    }
}
