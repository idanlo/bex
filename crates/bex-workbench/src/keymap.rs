//! Every default key of Bex, in one place.
//!
//! The table is `docs/design/ux-spec.md` section 2, and a test here fails when a key of it is missing. It names commands
//! by id, so it can hold the keys of commands that live in other crates: when a crate registers a [`crate::Command`] with
//! the id `files.rename`, the registry looks up `files.rename` here and binds F2. A command that is not registered yet
//! costs nothing. A key that is not in the spec stays with its command, see [`crate::Command::key`].
//!
//! # Who gets a key
//!
//! GPUI offers a key to the focused element first and then to everything around it. The contexts nest like this:
//!
//! ```text
//! Workbench                          the window's own keys
//!   TabStrip | Toolbar | AddressBar  arrows inside a bar
//!   AddressBar | SearchBox
//!     TextField                      the address while it is edited, what is searched for
//!   NavPane                          the navigation pane
//!   Offer                            the card at the first start
//!   FileList | Terminal | Storage    what the current tab shows
//!     TextField                      a rename box or another field inside it
//! Menu | Dialog | QuickLook | Palette    overlays: NOT inside Workbench
//!   TextField | Choice
//! ```
//!
//! Nesting alone is not enough for a field inside a list. A key that the field has no use for would go on to the list:
//! Space would open Quick Look in the middle of a name, and Delete at the end of the text would delete the file. So the
//! rows for lists, maps and trees say `FileList && !TextField`, and so does Backspace for Back. Use [`IN_LIST`],
//! [`IN_STORAGE`] and [`IN_NAV_PANE`] for keys of your own, and nothing has to be done in the list itself.
//!
//! While an overlay has the keyboard, the window's keys do not exist. Quick Look is the exception: it leaves the keyboard
//! in the list. The keys of its context are then offered to it before the list gets them.
//!
//! A terminal needs nearly every key for its program. The keys Bex keeps there are marked with [`Keys::in_terminal`];
//! all other keys of the window are switched off inside the `Terminal` context, so they arrive in the terminal as
//! ordinary key events.
//!
//! # Other keyboards
//!
//! GPUI calls a key by what it types, and with a Hebrew or French keyboard the keys beside the letters type other things.
//! So keys with a digit or a sign are bound to the place that they have on an American keyboard, and all of them again
//! when the person switches to another layout.

use std::rc::Rc;

use gpui::{
    Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, NoAction, SharedString,
};

use crate::{Command, registry::Registry};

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
    /// Around the search box.
    pub const SEARCH_BOX: &str = "SearchBox";
    /// The navigation pane.
    pub const NAV_PANE: &str = "NavPane";
    /// A list of files.
    pub const FILE_LIST: &str = "FileList";
    /// Any field that is being edited. `bex_ui::TextField` sets it by itself.
    pub const TEXT_FIELD: &str = "TextField";
    /// A check box, a switch or a group of radio buttons. The controls of `bex_ui` set it by themselves.
    pub const CHOICE: &str = "Choice";
    /// A terminal.
    pub const TERMINAL: &str = "Terminal";
    /// The storage map.
    pub const STORAGE: &str = "Storage";
    /// The card at the first start.
    pub const OFFER: &str = "Offer";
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

/// In a list of files, but not while a name is edited in it.
pub const IN_LIST: &str = "FileList && !TextField";
/// On the storage map, but not in a field on it.
pub const IN_STORAGE: &str = "Storage && !TextField";
/// In the navigation pane, but not while a name is edited in it.
pub const IN_NAV_PANE: &str = "NavPane && !TextField";
/// Anywhere in the window except in a field.
const NOT_TYPING: &str = "Workbench && !TextField";

/// One key for one command.
#[derive(Clone, Copy, Debug)]
pub struct Keys {
    /// The id of the [`crate::Command`].
    pub command: &'static str,
    /// GPUI's notation: `ctrl-shift-t`.
    pub keys: &'static str,
    /// Where the key works: a constant of [`context`], a path such as `Dialog > TextField`, or [`IN_LIST`].
    pub context: &'static str,
    /// Bex keeps this key of the window while a terminal has the focus.
    pub in_terminal: bool,
}

impl Keys {
    /// A key of the whole window, which a terminal would lose to it.
    fn belongs_to_window(&self) -> bool {
        self.context.starts_with(WORKBENCH)
    }
}

const fn window(command: &'static str, keys: &'static str) -> Keys {
    within(WORKBENCH, command, keys)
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
        in_terminal: false,
    }
}

/// The default keys. The first key of a command is the one that tooltips and menus show.
///
/// The 32 keys that move in a list are in [`LIST_KEYS`], and those that edit text in [`TEXT_KEYS`].
pub const DEFAULT_KEYS: &[Keys] = &[
    // Moving around and tabs.
    window("address.edit", "alt-d"),
    window("address.edit", "ctrl-l"),
    window("address.recent", "f4"),
    window("go.back", "alt-left"),
    within(NOT_TYPING, "go.back", "backspace"),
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
    // Only while the card of the first start asks.
    within(NOT_TYPING, "offer.wine.on", "alt-e"),
    within(OFFER, "overlay.dismiss", "escape"),
    // In a terminal, the plain keys belong to its program. These replace them.
    within(TERMINAL, "tab.close", "ctrl-shift-w"),
    within(TERMINAL, "tab.reopen", "ctrl-shift-t"),
    within(TERMINAL, "window.new", "ctrl-shift-n"),
    within(TERMINAL, "terminal.find", "ctrl-shift-f"),
    within(TERMINAL, "terminal.copy", "ctrl-shift-c"),
    within(TERMINAL, "terminal.paste", "ctrl-v"),
    within(TERMINAL, "terminal.paste", "ctrl-shift-v"),
    // In a list, besides moving.
    within(IN_LIST, "list.toggle", "ctrl-space"),
    // Stops loading, or takes a cut back: ux-spec.md section 2, "Esc".
    within(IN_LIST, "list.cancel", "escape"),
    within(IN_LIST, "view.fit_columns", "ctrl-+"),
    // Doing things to files.
    within(IN_LIST, "files.open", "enter"),
    within(IN_LIST, "files.open_in_new_tab", "ctrl-enter"),
    within(IN_LIST, "files.open_in_new_window", "shift-enter"),
    within(IN_LIST, "files.run_as_administrator", "ctrl-shift-enter"),
    within(IN_LIST, "files.rename", "f2"),
    within(IN_LIST, "files.delete", "delete"),
    within(IN_LIST, "files.delete", "ctrl-d"),
    within(IN_LIST, "files.delete_permanently", "shift-delete"),
    within(IN_LIST, "files.copy", "ctrl-c"),
    within(IN_LIST, "files.copy", "ctrl-insert"),
    within(IN_LIST, "files.cut", "ctrl-x"),
    within(IN_LIST, "files.paste", "ctrl-v"),
    within(IN_LIST, "files.paste", "shift-insert"),
    within(IN_LIST, "files.copy_path", "ctrl-shift-c"),
    within(IN_LIST, "files.undo", "ctrl-z"),
    within(IN_LIST, "files.redo", "ctrl-y"),
    within(IN_LIST, "files.new_folder", "ctrl-shift-n"),
    within(IN_LIST, "files.properties", "alt-enter"),
    within(IN_LIST, "files.select_all", "ctrl-a"),
    within(IN_LIST, "files.quick_look", "space"),
    // Views.
    within(IN_LIST, "view.extra_large_icons", "ctrl-shift-1"),
    within(IN_LIST, "view.large_icons", "ctrl-shift-2"),
    within(IN_LIST, "view.medium_icons", "ctrl-shift-3"),
    within(IN_LIST, "view.list", "ctrl-shift-4"),
    within(IN_LIST, "view.list", "ctrl-shift-5"),
    within(IN_LIST, "view.details", "ctrl-shift-6"),
    within(IN_LIST, "view.tiles", "ctrl-shift-7"),
    within(IN_LIST, "view.details", "ctrl-shift-8"),
    // The storage map. Backspace is Up here: "back out" of a rectangle, not back in the history.
    within(IN_STORAGE, "movement.up", "up"),
    within(IN_STORAGE, "movement.down", "down"),
    within(IN_STORAGE, "movement.left", "left"),
    within(IN_STORAGE, "movement.right", "right"),
    within(IN_STORAGE, "movement.first", "home"),
    within(IN_STORAGE, "movement.last", "end"),
    within(IN_STORAGE, "movement.activate", "enter"),
    within(IN_STORAGE, "go.up", "backspace"),
    within(IN_STORAGE, "files.quick_look", "space"),
    within(IN_STORAGE, "files.delete", "delete"),
    within(IN_STORAGE, "files.delete", "ctrl-d"),
    within(IN_STORAGE, "files.delete_permanently", "shift-delete"),
    within(IN_STORAGE, "files.copy_path", "ctrl-shift-c"),
    within(IN_STORAGE, "files.undo", "ctrl-z"),
    within(IN_STORAGE, "files.redo", "ctrl-y"),
    within(IN_STORAGE, "files.properties", "alt-enter"),
    // The navigation pane.
    within(IN_NAV_PANE, "movement.up", "up"),
    within(IN_NAV_PANE, "movement.down", "down"),
    within(IN_NAV_PANE, "movement.left", "left"),
    within(IN_NAV_PANE, "movement.right", "right"),
    within(IN_NAV_PANE, "movement.first", "home"),
    within(IN_NAV_PANE, "movement.last", "end"),
    within(IN_NAV_PANE, "movement.activate", "enter"),
    within(IN_NAV_PANE, "movement.activate", "space"),
    within(IN_NAV_PANE, "movement.activate_in_new_tab", "ctrl-enter"),
    // Windows gives the three keys of the number pad the names of their signs.
    within(IN_NAV_PANE, "movement.expand", "+"),
    within(IN_NAV_PANE, "movement.collapse", "-"),
    within(IN_NAV_PANE, "movement.expand_all", "*"),
    // The context menu of whatever has the keyboard. In a text field it is a key of `TEXT_KEYS`.
    within(IN_LIST, "menu.context", "shift-f10"),
    within(IN_LIST, "menu.context", "menu"),
    within(IN_STORAGE, "menu.context", "shift-f10"),
    within(IN_STORAGE, "menu.context", "menu"),
    within(IN_NAV_PANE, "menu.context", "shift-f10"),
    within(IN_NAV_PANE, "menu.context", "menu"),
    within(TAB_STRIP, "menu.context", "shift-f10"),
    within(TAB_STRIP, "menu.context", "menu"),
    within(TOOLBAR, "menu.context", "shift-f10"),
    within(TOOLBAR, "menu.context", "menu"),
    within(ADDRESS_BAR, "menu.context", "shift-f10"),
    within(ADDRESS_BAR, "menu.context", "menu"),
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
    // The address while it is edited, and the search box. Both are fields, and these are the keys a field leaves over.
    within("AddressBar > TextField", "address.go", "enter"),
    within(
        "AddressBar > TextField",
        "address.go_in_new_tab",
        "ctrl-enter",
    ),
    within("AddressBar > TextField", "address.leave", "escape"),
    within("AddressBar > TextField", "address.complete", "tab"),
    within("AddressBar > TextField", "movement.up", "up"),
    within("AddressBar > TextField", "movement.down", "down"),
    within("SearchBox > TextField", "search.enter_results", "enter"),
    within("SearchBox > TextField", "movement.down", "down"),
    within("SearchBox > TextField", "movement.up", "up"),
    within("SearchBox > TextField", "search.next", "f3"),
    within("SearchBox > TextField", "search.previous", "shift-f3"),
    within("SearchBox > TextField", "search.previous", "shift-enter"),
    within("SearchBox > TextField", "search.clear", "escape"),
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
    // On a button Enter presses that button. In a field or on a check box it means the main button.
    within("Dialog > TextField", "dialog.confirm", "enter"),
    within("Dialog > Choice", "dialog.confirm", "enter"),
    // Quick Look gets these before the list does, which keeps the keyboard. All others go to the list: Up and Down
    // change the selection, and Enter, F2 and Delete do what they always do.
    within(QUICK_LOOK, "overlay.dismiss", "escape"),
    within(QUICK_LOOK, "overlay.dismiss", "space"),
    within(QUICK_LOOK, "quicklook.full_screen", "f11"),
    within(QUICK_LOOK, "quicklook.previous", "left"),
    within(QUICK_LOOK, "quicklook.next", "right"),
    within(QUICK_LOOK, "quicklook.page_up", "pageup"),
    within(QUICK_LOOK, "quicklook.page_down", "pagedown"),
    within(QUICK_LOOK, "quicklook.first", "home"),
    within(QUICK_LOOK, "quicklook.last", "end"),
    // ux-spec.md section 11 has Ctrl+0; the keys beside it are what every program with a zoom has.
    within(QUICK_LOOK, "quicklook.zoom_in", "ctrl-+"),
    within(QUICK_LOOK, "quicklook.zoom_in", "ctrl-="),
    within(QUICK_LOOK, "quicklook.zoom_out", "ctrl--"),
    within(QUICK_LOOK, "quicklook.zoom_to_fit", "ctrl-0"),
    // Only while text is selected in it. Otherwise the list copies the file.
    within(QUICK_LOOK, "quicklook.copy", "ctrl-c"),
    within(PALETTE, "movement.up", "up"),
    within(PALETTE, "movement.down", "down"),
    within(PALETTE, "movement.activate", "enter"),
    within(PALETTE, "overlay.dismiss", "escape"),
];

/// Each key plain, with Shift, with Ctrl and with both, in the order of [`crate::actions::ListMove`].
macro_rules! list_keys {
    ($($name:literal: $key:literal),* $(,)?) => {
        &[$(
            within(IN_LIST, concat!("list.", $name), $key),
            within(IN_LIST, concat!("list.extend_", $name), concat!("shift-", $key)),
            within(IN_LIST, concat!("list.focus_", $name), concat!("ctrl-", $key)),
            within(IN_LIST, concat!("list.add_", $name), concat!("ctrl-shift-", $key)),
        )*]
    };
}

/// The keys that move in a list. All of them send one action, [`crate::actions::MoveInList`].
pub const LIST_KEYS: &[Keys] = list_keys! {
    "up": "up",
    "down": "down",
    "left": "left",
    "right": "right",
    "first": "home",
    "last": "end",
    "page_up": "pageup",
    "page_down": "pagedown",
};

/// The keys that edit text. They send [`bex_ui::EditText`] to the field.
pub const TEXT_KEYS: &[Keys] = &[
    within(TEXT_FIELD, "text.left", "left"),
    within(TEXT_FIELD, "text.right", "right"),
    within(TEXT_FIELD, "text.word_left", "ctrl-left"),
    within(TEXT_FIELD, "text.word_right", "ctrl-right"),
    within(TEXT_FIELD, "text.start", "home"),
    within(TEXT_FIELD, "text.start", "ctrl-home"),
    within(TEXT_FIELD, "text.end", "end"),
    within(TEXT_FIELD, "text.end", "ctrl-end"),
    within(TEXT_FIELD, "text.select_left", "shift-left"),
    within(TEXT_FIELD, "text.select_right", "shift-right"),
    within(TEXT_FIELD, "text.select_word_left", "ctrl-shift-left"),
    within(TEXT_FIELD, "text.select_word_right", "ctrl-shift-right"),
    within(TEXT_FIELD, "text.select_to_start", "shift-home"),
    within(TEXT_FIELD, "text.select_to_start", "ctrl-shift-home"),
    within(TEXT_FIELD, "text.select_to_end", "shift-end"),
    within(TEXT_FIELD, "text.select_to_end", "ctrl-shift-end"),
    within(TEXT_FIELD, "text.select_all", "ctrl-a"),
    within(TEXT_FIELD, "text.erase_left", "backspace"),
    within(TEXT_FIELD, "text.erase_left", "shift-backspace"),
    within(TEXT_FIELD, "text.erase_right", "delete"),
    within(TEXT_FIELD, "text.erase_word_left", "ctrl-backspace"),
    within(TEXT_FIELD, "text.erase_word_right", "ctrl-delete"),
    within(TEXT_FIELD, "text.cut", "ctrl-x"),
    within(TEXT_FIELD, "text.cut", "shift-delete"),
    within(TEXT_FIELD, "text.copy", "ctrl-c"),
    within(TEXT_FIELD, "text.copy", "ctrl-insert"),
    within(TEXT_FIELD, "text.paste", "ctrl-v"),
    within(TEXT_FIELD, "text.paste", "shift-insert"),
    within(TEXT_FIELD, "text.undo", "ctrl-z"),
    within(TEXT_FIELD, "text.redo", "ctrl-y"),
    within(TEXT_FIELD, "text.redo", "ctrl-shift-z"),
    within(TEXT_FIELD, "text.menu", "shift-f10"),
    within(TEXT_FIELD, "text.menu", "menu"),
];

/// Every default key.
pub fn all() -> impl Iterator<Item = &'static Keys> {
    DEFAULT_KEYS.iter().chain(LIST_KEYS).chain(TEXT_KEYS)
}

/// The bindings of one command. The registry calls this when the command is registered.
pub(crate) fn bindings(command: &Command, cx: &App) -> Vec<KeyBinding> {
    let (in_terminal, elsewhere): (Vec<Keys>, Vec<Keys>) = all()
        .filter(|keys| keys.command == command.id)
        .copied()
        .chain(command.keys.iter().copied())
        .partition(|keys| keys.context == TERMINAL);
    let action = |keys: &Keys| bind(keys.keys, command.action().boxed_clone(), keys.context, cx);
    let mut bindings: Vec<KeyBinding> = elsewhere.iter().flat_map(action).collect();
    // The terminal's program gets these.
    bindings.extend(
        elsewhere
            .iter()
            .filter(|keys| keys.belongs_to_window() && !keys.in_terminal)
            .flat_map(|keys| bind(keys.keys, Box::new(NoAction), TERMINAL, cx)),
    );
    // Of two bindings that fit equally well GPUI takes the later one, so what the command has in a terminal on purpose
    // comes last.
    bindings.extend(in_terminal.iter().flat_map(action));
    bindings
}

/// The binding of a key, or the two for one that is known by its sign and by its place. See [`is_by_place`].
fn bind(keys: &str, action: Box<dyn Action>, context: &str, cx: &App) -> Vec<KeyBinding> {
    let predicate = match KeyBindingContextPredicate::parse(context) {
        Ok(predicate) => Rc::new(predicate),
        Err(error) => {
            log::error!("key context {context:?}: {error:#}");
            return Vec::new();
        }
    };
    let mut bindings: Vec<KeyBinding> = is_by_place(keys)
        .iter()
        .filter_map(|by_place| {
            let (action, predicate) = (action.boxed_clone(), Some(predicate.clone()));
            KeyBinding::load(keys, action, predicate, *by_place, None, cx)
                .inspect_err(|error| log::error!("key {keys:?}: {error}"))
                .ok()
        })
        .collect();
    // Mostly the sign is in its usual place.
    bindings.dedup_by(|a, b| a.keystrokes() == b.keystrokes());
    bindings
}

/// Whether a key is the one that types this sign now, `false`, or the one that does so on an American keyboard, `true`.
fn is_by_place(keys: &str) -> &'static [bool] {
    match keys.rsplit('-').next().map(str::as_bytes) {
        // On a French keyboard digits need Shift, and Windows' own shortcuts don't.
        Some([b'0'..=b'9']) => &[true],
        // The number pad has these too, under the same names. (An empty name is a minus.)
        Some([b'+' | b'*' | b'=']) | Some([]) => &[false],
        // Ctrl+` is the key left of the 1, which types a semicolon in Hebrew. In Britain the sign is there but the key
        // has another number, so the sign counts as well.
        Some([sign]) if sign.is_ascii_punctuation() => &[false, true],
        _ => &[false],
    }
}

/// Binds the keys again when the person switches to another keyboard layout.
pub(crate) fn follow_keyboard(cx: &mut App) {
    cx.on_keyboard_layout_change(|cx| {
        let registry = Registry::get(cx);
        let commands = registry.command_order.iter();
        let bindings: Vec<KeyBinding> = commands
            .filter_map(|id| registry.commands.get(id))
            .flat_map(|command| bindings(command, cx))
            .collect();
        cx.clear_key_bindings();
        cx.bind_keys(bindings);
    })
    .detach();
}

/// What a key means to Quick Look, or to any other panel that leaves the keyboard in the list.
pub(crate) fn for_panel(typed: &Keystroke, cx: &App) -> Option<Command> {
    DEFAULT_KEYS
        .iter()
        .filter(|keys| keys.context == QUICK_LOOK)
        .find(|keys| {
            Keystroke::parse(keys.keys)
                .is_ok_and(|key| key.key == typed.key && key.modifiers == typed.modifiers)
        })
        .and_then(|keys| Command::find(keys.command, cx))
}

/// The key that tooltips and menus show for a command, such as "Ctrl+Shift+T".
pub fn shortcut(command: &str, cx: &App) -> Option<SharedString> {
    let own = Registry::get(cx)
        .commands
        .get(command)
        .map_or(&[][..], |command| &command.keys);
    shortcut_of(command, own)
}

/// The same for a command whose own keys are at hand.
pub(crate) fn shortcut_of(command: &str, own: &[Keys]) -> Option<SharedString> {
    keys_of(command, own)
        .find(|keys| keys.context != TERMINAL)
        .map(|keys| display_keys(keys.keys))
}

/// The key that does it while a terminal is in front, where Ctrl+W and most others belong to the program: what the
/// command has for terminals, or a key that Bex keeps everywhere.
pub(crate) fn shortcut_in_terminal(command: &str, own: &[Keys]) -> Option<SharedString> {
    keys_of(command, own)
        .find(|keys| keys.context == TERMINAL || keys.in_terminal)
        .map(|keys| display_keys(keys.keys))
}

fn keys_of(command: &str, own: &[Keys]) -> impl Iterator<Item = Keys> {
    all()
        .filter(move |keys| keys.command == command)
        .copied()
        .chain(own.iter().copied())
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
            "insert" => "Insert".into(),
            "backspace" => "Backspace".into(),
            "enter" => "Enter".into(),
            "space" => "Space".into(),
            "tab" => "Tab".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "pageup" => "Page Up".into(),
            "pagedown" => "Page Down".into(),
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

    use super::*;

    #[test]
    fn every_key_parses_and_is_used_once_per_context() {
        let mut seen = HashSet::new();
        for keys in all() {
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

    /// `docs/design/ux-spec.md` section 2, row by row. Alt+F4 and Win+E belong to Windows, and Ctrl and the wheel is no
    /// key. Tab in a rename box is up to the box: a field leaves it to whoever owns it.
    #[test]
    fn the_table_has_every_key_of_the_spec() {
        let window = [
            "alt-d",
            "ctrl-l",
            "f4",
            "alt-left",
            "backspace",
            "alt-right",
            "alt-up",
            "ctrl-n",
            "ctrl-t",
            "ctrl-w",
            "ctrl-shift-t",
            "ctrl-tab",
            "ctrl-shift-tab",
            "ctrl-1",
            "ctrl-2",
            "ctrl-3",
            "ctrl-4",
            "ctrl-5",
            "ctrl-6",
            "ctrl-7",
            "ctrl-8",
            "ctrl-9",
            "ctrl-shift-,",
            "f6",
            "shift-f6",
            "tab",
            "shift-tab",
            "ctrl-shift-e",
            "ctrl-shift-p",
            "ctrl-e",
            "ctrl-f",
            "f3",
            "ctrl-`",
            "f11",
            "f5",
            "ctrl-r",
            "alt-p",
            "alt-shift-p",
            "alt-e",
        ];
        let tabs = [
            "ctrl-shift-left",
            "ctrl-shift-right",
            "ctrl-shift-up",
            "ctrl-shift-down",
            "shift-f10",
            "menu",
        ];
        let list = [
            "enter",
            "ctrl-enter",
            "shift-enter",
            "ctrl-shift-enter",
            "ctrl-space",
            "space",
            "ctrl-a",
            "escape",
            "f2",
            "delete",
            "ctrl-d",
            "shift-delete",
            "ctrl-c",
            "ctrl-x",
            "ctrl-v",
            "ctrl-shift-c",
            "ctrl-z",
            "ctrl-y",
            "ctrl-shift-n",
            "alt-enter",
            "shift-f10",
            "menu",
            "ctrl-shift-1",
            "ctrl-shift-2",
            "ctrl-shift-3",
            "ctrl-shift-4",
            "ctrl-shift-5",
            "ctrl-shift-6",
            "ctrl-shift-7",
            "ctrl-shift-8",
            "ctrl-+",
        ];
        let moves = [
            "up", "down", "left", "right", "home", "end", "pageup", "pagedown",
        ];
        let nav = [
            "up",
            "down",
            "enter",
            "space",
            "right",
            "left",
            "ctrl-enter",
            "+",
            "-",
            "*",
            "shift-f10",
            "menu",
        ];
        let storage = [
            "backspace",
            "enter",
            "up",
            "down",
            "left",
            "right",
            "space",
            "delete",
            "shift-delete",
        ];
        let has = |context: &str, key: &str| {
            assert!(
                all().any(|keys| keys.keys == key && keys.context.starts_with(context)),
                "{key} is missing in {context}"
            );
        };
        for key in window {
            has(WORKBENCH, key);
        }
        for key in tabs {
            has(TAB_STRIP, key);
        }
        for key in list {
            has(FILE_LIST, key);
        }
        for key in moves {
            for with in ["", "shift-", "ctrl-", "ctrl-shift-"] {
                has(FILE_LIST, &format!("{with}{key}"));
            }
        }
        for key in nav {
            has(NAV_PANE, key);
        }
        for key in storage {
            has(STORAGE, key);
        }
        for key in ["up", "down", "enter", "escape"] {
            has(PALETTE, key);
        }
        for key in [
            "space", "escape", "f11", "left", "right", "pageup", "pagedown", "home", "end",
        ] {
            has(QUICK_LOOK, key);
        }
    }

    #[test]
    fn no_key_of_a_list_works_while_its_name_is_edited() {
        for keys in all() {
            let holds_fields = [FILE_LIST, STORAGE, NAV_PANE]
                .iter()
                .any(|context| keys.context.starts_with(context));
            if holds_fields {
                assert!(keys.context.ends_with("!TextField"), "{keys:?}");
            }
        }
    }

    #[test]
    fn signs_are_known_by_their_place_too() {
        for (keys, by_place) in [
            ("ctrl-`", &[false, true][..]),
            ("ctrl-shift-,", &[false, true]),
            ("ctrl-1", &[true]),
            ("ctrl-shift-8", &[true]),
            ("ctrl-+", &[false]),
            ("-", &[false]),
            ("ctrl--", &[false]),
            ("ctrl-t", &[false]),
            ("f3", &[false]),
            ("ctrl-shift-pagedown", &[false]),
        ] {
            assert_eq!(is_by_place(keys), by_place, "{keys}");
        }
    }

    #[test]
    fn keys_are_written_as_on_the_keyboard() {
        assert_eq!(display_keys("ctrl-shift-t").as_ref(), "Ctrl+Shift+T");
        assert_eq!(display_keys("alt-left").as_ref(), "Alt+Left");
        assert_eq!(display_keys("f5").as_ref(), "F5");
        assert_eq!(display_keys("ctrl-shift-,").as_ref(), "Ctrl+Shift+,");
        assert_eq!(shortcut_of("go.refresh", &[]).as_deref(), Some("F5"));
        assert_eq!(shortcut_of("no.such.command", &[]), None);
        assert_eq!(shortcut_of("tab.close", &[]).as_deref(), Some("Ctrl+W"));
        let in_terminal = |command| shortcut_in_terminal(command, &[]);
        assert_eq!(in_terminal("tab.close").as_deref(), Some("Ctrl+Shift+W"));
        assert_eq!(in_terminal("tab.next").as_deref(), Some("Ctrl+Tab"));
        assert_eq!(in_terminal("terminal.paste").as_deref(), Some("Ctrl+V"));
        assert_eq!(in_terminal("tab.new"), None, "Ctrl+T goes to the program");
        let own = [within(IN_LIST, "no.such.command", "ctrl-k")];
        assert_eq!(
            shortcut_of("no.such.command", &own).as_deref(),
            Some("Ctrl+K")
        );
    }
}
