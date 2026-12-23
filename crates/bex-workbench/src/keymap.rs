//! Every default key of Bex, in one place.
//!
//! The table is `docs/design/ux-spec.md` section 2. It names commands by id, so it can hold the keys of commands that
//! live in other crates: when a crate registers a [`crate::Command`] with the id `files.rename`, the registry looks up
//! `files.rename` here and binds F2. A command that is not registered yet costs nothing.
//!
//! # Who gets a key
//!
//! GPUI offers a key to the focused element first and then to everything around it. The contexts nest like this:
//!
//! ```text
//! Workbench                          the window's own keys
//!   TabStrip | Toolbar | AddressBar  arrows inside a bar
//!   NavPane                          the navigation pane
//!   FileList | Terminal | Storage    what the current tab shows
//!     TextField                      a rename box or another field inside it
//! Menu | Dialog | QuickLook | Palette    overlays: NOT inside Workbench
//!   TextField
//! ```
//!
//! That gives the order of the UX spec without any code: a text field wins over the pane it is in, a pane over the
//! window, and while an overlay has the keyboard the window's keys do not exist.
//!
//! A terminal needs nearly every key for its program. The keys Bex keeps there are marked with [`Keys::in_terminal`];
//! all other keys of the window are switched off inside the `Terminal` context, so they arrive in the terminal as
//! ordinary key events.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, NoAction, SharedString};

/// Names of the key contexts. Give a pane its context with `.key_context(context::FILE_LIST)`.
pub mod context {
    /// Everything in the window except overlays.
    pub const WORKBENCH: &str = "Workbench";
    /// The tabs, in both layouts.
    pub const TAB_STRIP: &str = "TabStrip";
    /// The navigation buttons, the command bar and the status bar: arrows move between buttons.
    pub const TOOLBAR: &str = "Toolbar";
    /// The address area.
    pub const ADDRESS_BAR: &str = "AddressBar";
    /// The navigation pane.
    pub const NAV_PANE: &str = "NavPane";
    /// A list of files.
    pub const FILE_LIST: &str = "FileList";
    /// Any field that is being edited.
    pub const TEXT_FIELD: &str = "TextField";
    /// A terminal.
    pub const TERMINAL: &str = "Terminal";
    /// The storage map.
    pub const STORAGE: &str = "Storage";
    /// An open menu.
    pub const MENU: &str = "Menu";
    /// An open dialog.
    pub const DIALOG: &str = "Dialog";
    /// Quick Look.
    pub const QUICK_LOOK: &str = "QuickLook";
    /// The command palette.
    pub const PALETTE: &str = "Palette";
}

use context::*;

/// One key for one command.
#[derive(Clone, Copy, Debug)]
pub struct Keys {
    /// The id of the [`crate::Command`].
    pub command: &'static str,
    /// GPUI's notation: `ctrl-shift-t`.
    pub keys: &'static str,
    /// The context the key works in: a constant of [`context`], or a path such as `Dialog > TextField`.
    pub context: &'static str,
    /// Bex keeps this key while a terminal has the focus.
    pub in_terminal: bool,
}

const fn window(command: &'static str, keys: &'static str) -> Keys {
    Keys {
        command,
        keys,
        context: WORKBENCH,
        in_terminal: false,
    }
}

const fn everywhere(command: &'static str, keys: &'static str) -> Keys {
    Keys {
        command,
        keys,
        context: WORKBENCH,
        in_terminal: true,
    }
}

const fn within(context: &'static str, command: &'static str, keys: &'static str) -> Keys {
    Keys {
        command,
        keys,
        context,
        in_terminal: true,
    }
}

/// The default keys. The first key of a command is the one that tooltips and menus show.
pub const DEFAULT_KEYS: &[Keys] = &[
    // Moving around and tabs.
    window("address.edit", "alt-d"),
    window("address.edit", "ctrl-l"),
    window("address.recent", "f4"),
    window("go.back", "alt-left"),
    window("go.back", "backspace"),
    window("go.forward", "alt-right"),
    window("go.up", "alt-up"),
    window("go.refresh", "f5"),
    window("go.refresh", "ctrl-r"),
    window("window.new", "ctrl-n"),
    window("tab.new", "ctrl-t"),
    window("tab.close", "ctrl-w"),
    window("tab.reopen", "ctrl-shift-t"),
    everywhere("tab.next", "ctrl-tab"),
    everywhere("tab.previous", "ctrl-shift-tab"),
    everywhere("tab.1", "ctrl-1"),
    everywhere("tab.2", "ctrl-2"),
    everywhere("tab.3", "ctrl-3"),
    everywhere("tab.4", "ctrl-4"),
    everywhere("tab.5", "ctrl-5"),
    everywhere("tab.6", "ctrl-6"),
    everywhere("tab.7", "ctrl-7"),
    everywhere("tab.8", "ctrl-8"),
    everywhere("tab.last", "ctrl-9"),
    window("tabs.side", "ctrl-shift-,"),
    within(TAB_STRIP, "tab.move_backward", "ctrl-shift-left"),
    within(TAB_STRIP, "tab.move_backward", "ctrl-shift-up"),
    within(TAB_STRIP, "tab.move_forward", "ctrl-shift-right"),
    within(TAB_STRIP, "tab.move_forward", "ctrl-shift-down"),
    everywhere("pane.next", "f6"),
    everywhere("pane.previous", "shift-f6"),
    window("focus.next", "tab"),
    window("focus.previous", "shift-tab"),
    window("nav.reveal", "ctrl-shift-e"),
    everywhere("palette.open", "ctrl-shift-p"),
    window("search.focus", "ctrl-e"),
    window("search.focus", "ctrl-f"),
    window("search.focus", "f3"),
    everywhere("terminal.new", "ctrl-`"),
    everywhere("window.full_screen", "f11"),
    window("preview.toggle", "alt-p"),
    window("preview.toggle", "alt-shift-p"),
    // In a terminal, the plain keys belong to its program. These replace them.
    within(TERMINAL, "tab.close", "ctrl-shift-w"),
    within(TERMINAL, "tab.reopen", "ctrl-shift-t"),
    within(TERMINAL, "window.new", "ctrl-shift-n"),
    within(TERMINAL, "terminal.find", "ctrl-shift-f"),
    within(TERMINAL, "terminal.copy", "ctrl-shift-c"),
    within(TERMINAL, "terminal.paste", "ctrl-v"),
    within(TERMINAL, "terminal.paste", "ctrl-shift-v"),
    // Doing things to files.
    within(FILE_LIST, "files.open", "enter"),
    within(FILE_LIST, "files.open_in_new_tab", "ctrl-enter"),
    within(FILE_LIST, "files.open_in_new_window", "shift-enter"),
    within(FILE_LIST, "files.run_as_administrator", "ctrl-shift-enter"),
    within(FILE_LIST, "files.rename", "f2"),
    within(FILE_LIST, "files.delete", "delete"),
    within(FILE_LIST, "files.delete", "ctrl-d"),
    within(FILE_LIST, "files.delete_permanently", "shift-delete"),
    within(FILE_LIST, "files.copy", "ctrl-c"),
    within(FILE_LIST, "files.cut", "ctrl-x"),
    within(FILE_LIST, "files.paste", "ctrl-v"),
    within(FILE_LIST, "files.copy_path", "ctrl-shift-c"),
    within(FILE_LIST, "files.undo", "ctrl-z"),
    within(FILE_LIST, "files.redo", "ctrl-y"),
    within(FILE_LIST, "files.new_folder", "ctrl-shift-n"),
    within(FILE_LIST, "files.properties", "alt-enter"),
    within(FILE_LIST, "files.context_menu", "shift-f10"),
    within(FILE_LIST, "files.context_menu", "menu"),
    within(FILE_LIST, "files.select_all", "ctrl-a"),
    within(FILE_LIST, "files.quick_look", "space"),
    // Views.
    within(FILE_LIST, "view.extra_large_icons", "ctrl-shift-1"),
    within(FILE_LIST, "view.large_icons", "ctrl-shift-2"),
    within(FILE_LIST, "view.medium_icons", "ctrl-shift-3"),
    within(FILE_LIST, "view.list", "ctrl-shift-4"),
    within(FILE_LIST, "view.list", "ctrl-shift-5"),
    within(FILE_LIST, "view.details", "ctrl-shift-6"),
    within(FILE_LIST, "view.tiles", "ctrl-shift-7"),
    within(FILE_LIST, "view.details", "ctrl-shift-8"),
    // The navigation pane.
    within(NAV_PANE, "movement.up", "up"),
    within(NAV_PANE, "movement.down", "down"),
    within(NAV_PANE, "movement.left", "left"),
    within(NAV_PANE, "movement.right", "right"),
    within(NAV_PANE, "movement.first", "home"),
    within(NAV_PANE, "movement.last", "end"),
    within(NAV_PANE, "movement.activate", "enter"),
    within(NAV_PANE, "movement.activate", "space"),
    within(NAV_PANE, "movement.activate_in_new_tab", "ctrl-enter"),
    // Bars: one stop for Tab, arrows inside.
    within(TAB_STRIP, "movement.left", "left"),
    within(TAB_STRIP, "movement.left", "up"),
    within(TAB_STRIP, "movement.right", "right"),
    within(TAB_STRIP, "movement.right", "down"),
    within(TAB_STRIP, "movement.first", "home"),
    within(TAB_STRIP, "movement.last", "end"),
    within(TOOLBAR, "movement.left", "left"),
    within(TOOLBAR, "movement.right", "right"),
    within(TOOLBAR, "movement.first", "home"),
    within(TOOLBAR, "movement.last", "end"),
    within(ADDRESS_BAR, "movement.left", "left"),
    within(ADDRESS_BAR, "movement.right", "right"),
    within(ADDRESS_BAR, "movement.first", "home"),
    within(ADDRESS_BAR, "movement.last", "end"),
    // Overlays. They are outside the Workbench context, so nothing above applies in them.
    within(MENU, "movement.up", "up"),
    within(MENU, "movement.down", "down"),
    within(MENU, "movement.left", "left"),
    within(MENU, "movement.right", "right"),
    within(MENU, "movement.first", "home"),
    within(MENU, "movement.last", "end"),
    within(MENU, "movement.activate", "enter"),
    within(MENU, "movement.activate", "space"),
    within(MENU, "movement.up", "shift-tab"),
    within(MENU, "movement.down", "tab"),
    within(MENU, "overlay.dismiss", "escape"),
    within(DIALOG, "focus.next", "tab"),
    within(DIALOG, "focus.previous", "shift-tab"),
    within(DIALOG, "overlay.dismiss", "escape"),
    // On a button Enter presses that button. In a field it means the main button.
    within("Dialog > TextField", "dialog.confirm", "enter"),
    within(QUICK_LOOK, "overlay.dismiss", "escape"),
    within(QUICK_LOOK, "overlay.dismiss", "space"),
    within(QUICK_LOOK, "focus.next", "tab"),
    within(QUICK_LOOK, "focus.previous", "shift-tab"),
    within(PALETTE, "overlay.dismiss", "escape"),
];

/// The bindings of one command. The registry calls this when the command is registered.
pub(crate) fn bindings(command: &str, action: &dyn Action, cx: &App) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    for keys in DEFAULT_KEYS.iter().filter(|keys| keys.command == command) {
        bindings.extend(bind(keys.keys, action.boxed_clone(), keys.context, cx));
        if keys.context == WORKBENCH && !keys.in_terminal {
            bindings.extend(bind(keys.keys, Box::new(NoAction), TERMINAL, cx));
        }
    }
    bindings
}

fn bind(keys: &str, action: Box<dyn Action>, context: &str, cx: &App) -> Option<KeyBinding> {
    let predicate = match KeyBindingContextPredicate::parse(context) {
        Ok(predicate) => Rc::new(predicate),
        Err(error) => {
            log::error!("key context {context:?}: {error:#}");
            return None;
        }
    };
    KeyBinding::load(keys, action, Some(predicate), false, None, cx)
        .inspect_err(|error| log::error!("key {keys:?}: {error}"))
        .ok()
}

/// The key that tooltips and menus show for a command, such as "Ctrl+Shift+T".
pub fn shortcut(command: &str) -> Option<SharedString> {
    DEFAULT_KEYS
        .iter()
        .find(|keys| keys.command == command && keys.context != TERMINAL)
        .map(|keys| display_keys(keys.keys))
}

/// Writes `ctrl-shift-t` the way Windows does: "Ctrl+Shift+T".
pub fn display_keys(keys: &str) -> SharedString {
    keys.split('-')
        .map(|part| match part {
            "ctrl" => "Ctrl".into(),
            "shift" => "Shift".into(),
            "alt" => "Alt".into(),
            "win" => "Win".into(),
            "left" => "Left".into(),
            "right" => "Right".into(),
            "up" => "Up".into(),
            "down" => "Down".into(),
            "escape" => "Esc".into(),
            "delete" => "Delete".into(),
            "backspace" => "Backspace".into(),
            "enter" => "Enter".into(),
            "space" => "Space".into(),
            "tab" => "Tab".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "menu" => "Menu".into(),
            other => other.to_uppercase(),
        })
        .collect::<Vec<String>>()
        .join("+")
        .into()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::Keystroke;

    use super::*;

    #[test]
    fn every_key_parses_and_is_used_once_per_context() {
        let mut seen = HashSet::new();
        for keys in DEFAULT_KEYS {
            assert!(Keystroke::parse(keys.keys).is_ok(), "{keys:?}");
            assert!(
                KeyBindingContextPredicate::parse(keys.context).is_ok(),
                "{keys:?}"
            );
            assert!(
                seen.insert((keys.context, keys.keys)),
                "{keys:?} is bound twice"
            );
        }
    }

    #[test]
    fn keys_are_written_as_on_the_keyboard() {
        assert_eq!(display_keys("ctrl-shift-t").as_ref(), "Ctrl+Shift+T");
        assert_eq!(display_keys("alt-left").as_ref(), "Alt+Left");
        assert_eq!(display_keys("f5").as_ref(), "F5");
        assert_eq!(display_keys("ctrl-shift-,").as_ref(), "Ctrl+Shift+,");
        assert_eq!(shortcut("go.refresh").as_deref(), Some("F5"));
        assert_eq!(shortcut("no.such.command"), None);
    }
}
