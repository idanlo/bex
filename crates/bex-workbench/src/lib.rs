//! The window: title bar, tabs, navigation row, command bar, navigation pane, status bar, overlays, commands and keys.
//!
//! This crate knows nothing about files, S3 or terminals. It draws the frame that they have in common and gives them
//! places to put themselves in. Each feature crate has an `init(cx)`; `bex-app` calls [`init`] first, then theirs, and
//! then opens a window with [`open_window`].
//!
//! # What a feature crate can add
//!
//! | To add | Write | Register it with |
//! | --- | --- | --- |
//! | Something that fills a tab | a view that implements [`TabItem`] | [`register_tab_kind`] |
//! | Something a person can do | a GPUI action and a [`Command`] for it | [`register_command`] |
//! | A key for it | nothing, if `docs/design/ux-spec.md` has it: [`keymap`] finds it by the command's id. Otherwise [`Command::key`] | nothing |
//! | A part of the navigation pane | an entity that implements [`NavSection`] | [`register_nav_section`] |
//! | Lines in the menu beside "New tab" | [`NewTabEntry`]s | [`TabKind::entries`] or [`register_new_tab_entries`] |
//! | Something in the status bar | any view | [`register_status_item`] |
//! | The preview pane | a view that implements [`PreviewView`] | [`register_preview`] |
//! | What text in the address bar means | nothing for paths and names: [`init_addresses`]. A function for words of your own | [`register_address_words`] |
//! | A question before a window closes | a function | [`register_close_guard`] |
//! | Files dropped on tabs, breadcrumbs and the navigation pane | a function | [`register_drop_targets`] |
//! | Files dropped on something that wants only their paths | an element | [`take_dropped_paths`] |
//! | An action for the whole window | a function | [`register_action`] |
//! | Something above the window | a view that is a [`gpui::ManagedView`] | nothing: call [`show_overlay`], [`show_menu`] or [`show_dialog`] |
//!
//! What is registered is called while nothing is borrowed, so it can read the [`Workbench`] it gets. Code that runs
//! while drawing is the exception, and its documentation says so.
//!
//! # Where a tab is, and what is selected in it
//!
//! [`TabItem::location`] and [`TabItem::selection`] are how the parts of Bex work together without knowing each other.
//! The preview pane, Quick Look, the status bar, "New terminal here" and every command read them, from
//! [`Workbench::active_tab`] or from the [`CommandScope`] of a command. In the other direction,
//! [`Workbench::open_location`] opens any place, in the kind of tab that [`TabKind::serves`] it.
//!
//! A whole feature crate, small. `docs/building-on-the-foundation.md` has a piece of code for each line of the table above,
//! and `bex-browser` is a real tab, with a list, a history, breadcrumbs and a context menu.
//!
//! ```no_run
//! use bex_ui::{ControlExt as _, IconName, IconSource};
//! use bex_workbench::{
//!     BarItem, Command, CommandBarLayout, NewTabEntry, TabEvent, TabItem, TabKind, TabRequest, context,
//!     register_command, register_tab_kind,
//! };
//! use gpui::{
//!     App, AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
//!     Render, Role, SharedString, Styled as _, Window, actions, div,
//! };
//!
//! actions!(storage, [Rescan]);
//!
//! struct StorageTab {
//!     scanning: bool,
//!     focus_handle: FocusHandle,
//! }
//!
//! impl StorageTab {
//!     fn rescan(&mut self, cx: &mut Context<Self>) {
//!         self.scanning = true;
//!         // Draws this view again. The bars around it are not this view, so they are told what changed.
//!         cx.notify();
//!         cx.emit(TabEvent::Commands);
//!     }
//! }
//!
//! impl EventEmitter<TabEvent> for StorageTab {}
//!
//! impl Focusable for StorageTab {
//!     fn focus_handle(&self, _: &App) -> FocusHandle {
//!         self.focus_handle.clone()
//!     }
//! }
//!
//! impl TabItem for StorageTab {
//!     fn kind(&self) -> &'static str {
//!         "storage"
//!     }
//!     fn title(&self, _: &App) -> SharedString {
//!         "Storage".into()
//!     }
//!     fn icon(&self, _: &App) -> IconSource {
//!         IconName::Storage.into()
//!     }
//!     fn command_bar(&self, _: &App) -> CommandBarLayout {
//!         CommandBarLayout { items: vec![BarItem::labelled("storage.rescan")], ..Default::default() }
//!     }
//!     fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
//!         if active && !self.scanning {
//!             self.rescan(cx);
//!         }
//!     }
//! }
//!
//! impl Render for StorageTab {
//!     fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
//!         div()
//!             .control("storage.map", Role::List, "Map of Local Disk (C:)")
//!             .key_context(context::STORAGE)
//!             .track_focus(&self.focus_handle)
//!             .on_action(cx.listener(|tab, _: &Rescan, _, cx| tab.rescan(cx)))
//!             .size_full()
//!     }
//! }
//!
//! /// Called by `bex-app`, after `bex_workbench::init`.
//! pub fn init(cx: &mut App) {
//!     register_tab_kind(
//!         TabKind::new("storage", 200, |_request, _workbench, _window, cx| {
//!             Ok(cx.new(|cx| StorageTab { scanning: false, focus_handle: cx.focus_handle() }))
//!         })
//!         .entries(|_| {
//!             vec![NewTabEntry {
//!                 id: "newstoragetab".into(),
//!                 name: "Storage".into(),
//!                 icon: IconName::Storage.into(),
//!                 request: TabRequest::new("storage"),
//!             }]
//!         }),
//!         cx,
//!     );
//!     register_command(
//!         Command::new("storage.rescan", "Rescan", Rescan)
//!             .icon(IconName::Refresh)
//!             .enabled(|scope, cx| scope.tab_as::<StorageTab>().is_some_and(|tab| !tab.read(cx).scanning)),
//!         cx,
//!     );
//! }
//! # fn main() {}
//! ```
//!
//! # How a tab and the window talk
//!
//! The window asks the tab, through [`TabItem`], whenever it draws a bar. The tab never pushes anything: when an answer
//! changes it emits a [`TabEvent`], and the window redraws the bars that show it. In the other direction a tab calls
//! methods of [`Workbench`]: open a tab, close it, move the keyboard. Those can be called at any time.
//!
//! # Settings
//!
//! [`AppSettings`] and [`AppState`] are what the person chose and what Bex remembers by itself. Read them anywhere,
//! change them with `update`, and observe them as globals. This crate applies those that are about the whole window.
//!
//! # Drawing
//!
//! Every pane is an entity of its own and is drawn from cache until it is notified. Nothing here redraws by itself, so
//! a window that nobody touches uses no CPU. Keep it that way: subscribe to [`WorkbenchEvent`] and notify only for what
//! your view shows.
//!
//! # Keys and menus
//!
//! The arrow keys of a list arrive as [`actions::MoveInList`], those of the storage map as the movements of [`actions`].
//! Answer [`actions::ShowContextMenu`] for Shift+F10 and the Menu key, with the same function that a right click calls.
//! While a name is edited in a list or in the navigation pane, their keys belong to the text; [`keymap::IN_LIST`] says it
//! for keys of your own.
//!
//! # Lists that are edited in place
//!
//! `bex_ui::TextField` emits `Blurred` when it loses the keyboard. Its own context menu takes the keyboard too, so ask
//! [`OverlayStack::has_keyboard`] before you end a rename because of it.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

#![warn(missing_docs)]

pub mod actions;
mod address;
mod addresses;
mod caption;
mod command;
mod command_bar;
mod file_explorer;
pub mod keymap;
mod layout;
mod navigation_pane;
mod navigation_row;
mod offer;
mod overlay;
mod palette;
mod registry;
mod restart;
mod saved;
mod session;
mod settings_page;
mod status_bar;
mod tab;
mod tab_strip;
#[cfg(test)]
mod tests;
mod win_e;
mod window;
mod workbench;

pub use address::{AddressResolver, Destination, Suggestion, find_folder, not_found};
pub use addresses::{Spelling, init_addresses, on_spelling};
pub use command::{
    Availability, BarItem, BarMenu, Command, CommandBarLayout, CommandScope, MenuBuilder,
};
pub use keymap::context;
pub use layout::ShellLayout;
pub use navigation_pane::{NavGap, NavNode, NavSection, place_name};
pub use offer::{
    Offer, init_offer, look as look_for_offer, look_again as look_for_offer_again, no_more_offers,
    offer_late, offer_update,
};
pub use overlay::{
    Dialog, DialogAnswer, LazyEntries, Menu, MenuEntry, MenuItem, MenuItemKind, MenuOptions,
    OverlayId, OverlayMotion, OverlayOptions, OverlayStack, Placement, set_double_click_time,
    show_dialog, show_menu, show_overlay,
};
pub use registry::has_tab_kind;
pub use registry::{
    DropPart, DropTarget, PathTaker, PreviewView, StatusItem, StatusSide, ViewFactory, nav_gap,
    path_taker, register_action, register_address_resolver, register_address_words,
    register_close_guard, register_command, register_diagnostics, register_drop_targets,
    register_nav_section, register_new_tab_entries, register_pinned_places, register_preview,
    register_status_item, register_tab_kind, set_default_tab, take_dropped_paths,
};
pub use restart::restart;
pub use saved::{AppSettings, AppState, SavedFiles, for_this_run, init_saved};
pub use session::{LaunchRequest, open_launched, open_session, show_last_window};
pub use settings_page::{
    SettingRow, SettingsSection, Shell, register_settings_rows, set_shells, setting_is_obeyed,
    settings_rows_changed,
};
pub use tab::{
    Address, CloseDecision, Crumb, History, HistoryEntry, NavigateTo, Navigation, NewTabEntry,
    OnWait, SearchScope, SearchState, SearchStep, SelectedItem, StatusText, TabEvent, TabHandle,
    TabItem, TabKind, TabRequest, TabSelection, nav_key,
};
pub use win_e::explain as why_not_switched;
pub use window::{WindowRequest, open_window};
pub use workbench::{OpenIn, Pane, TabPosition, Workbench, WorkbenchEvent};

/// The guide for feature crates. Its code is tested like the examples in here.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/building-on-the-foundation.md")]
mod guide {}

use bex_ui::{CaretStep, EditText, IconName, TextField, TextMenuPlace, TooltipLayer};
use gpui::{App, Entity, Focusable as _, Window};

use crate::{actions::*, registry::Registry};

/// Prepares the workbench. Call it once, after `bex_ui::Theme::init` and before any other crate's `init`.
pub fn init(cx: &mut App) {
    cx.set_global(Registry::default());
    cx.set_global(ShellLayout::default());
    saved::init_defaults(cx);
    register_shell_commands(cx);
    register_text_commands(cx);
    settings_page::init(cx);
    file_explorer::init(cx);
    palette::init(cx);
    TextField::set_menu(cx, show_text_menu);
    Menu::set_presenter(cx, overlay::present_menu);
    keymap::follow_keyboard(cx);

    // Any key puts the tooltip away. Esc does only that, if there is one.
    cx.intercept_keystrokes(|event, window, cx| {
        let had_tooltip =
            TooltipLayer::of(window, cx).update(cx, |tooltip, cx| tooltip.dismiss(cx));
        if had_tooltip && event.keystroke.key == "escape" {
            cx.stop_propagation();
            return;
        }
        OverlayStack::offer_key(event, window, cx);
    })
    .detach();
}

fn register_shell_commands(cx: &mut App) {
    let can = |test: fn(Navigation) -> bool| {
        move |scope: &CommandScope, cx: &App| {
            scope
                .tab
                .as_ref()
                .is_some_and(|tab| test(tab.navigation(cx)))
        }
    };
    let commands = [
        Command::new("go.back", "Back", GoBack)
            .icon(IconName::Back)
            .enabled(can(|navigation| navigation.back)),
        Command::new("go.forward", "Forward", GoForward)
            .icon(IconName::Forward)
            .enabled(can(|navigation| navigation.forward)),
        Command::new("go.up", "Up to the parent folder", GoUp)
            .icon(IconName::Up)
            .enabled(can(|navigation| navigation.up)),
        Command::new("go.refresh", "Refresh", Refresh)
            .icon(IconName::Refresh)
            .enabled(can(|navigation| navigation.refresh)),
        Command::new("address.edit", "Edit address", EditAddress),
        Command::new("address.recent", "Recent locations", ShowRecentLocations)
            .icon(IconName::Recent),
        Command::new("address.go", "Go to address", GoToAddress).internal(),
        Command::new(
            "address.go_in_new_tab",
            "Go to address in new tab",
            GoToAddressInNewTab,
        )
        .internal(),
        Command::new("address.complete", "Take suggestion", CompleteAddress).internal(),
        Command::new("address.leave", "Leave address", LeaveAddress).internal(),
        Command::new("search.focus", "Search", FocusSearch)
            .icon(IconName::Search)
            .enabled(|scope, cx| {
                let tab = scope.tab.as_ref();
                tab.is_some_and(|tab| tab.search_hint(cx).is_some())
            }),
        Command::new("search.enter_results", "Go to results", EnterResults).internal(),
        Command::new("search.next", "Next match", NextMatch).internal(),
        Command::new("search.previous", "Previous match", PreviousMatch).internal(),
        Command::new("search.clear", "Clear search", ClearSearch).internal(),
        Command::new("window.new", "New window", NewWindow).icon(IconName::NewWindow),
        Command::new("window.full_screen", "Full screen", ToggleFullScreen)
            .icon(IconName::FullScreen),
        Command::new("tab.new", "New tab", NewTab).icon(IconName::Add),
        Command::new("tab.close", "Close tab", CloseTab).icon(IconName::Close),
        Command::new("tab.reopen", "Reopen closed tab", ReopenTab).icon(IconName::History),
        Command::new("tab.next", "Next tab", NextTab),
        Command::new("tab.previous", "Previous tab", PreviousTab),
        Command::new("tab.last", "Last tab", LastTab),
        Command::new("tab.move_backward", "Move tab back", MoveTabBackward).internal(),
        Command::new("tab.move_forward", "Move tab forward", MoveTabForward).internal(),
        Command::new("tabs.side", "Put tabs on the side", ToggleSideTabs)
            .icon(IconName::PaneLeft)
            .automation_id("commands.tabsside")
            .name_when(|_, cx| {
                if ShellLayout::get(cx).side_tabs {
                    "Put tabs on top".into()
                } else {
                    "Put tabs on the side".into()
                }
            }),
        Command::new("tabs.collapse", "Collapse side tabs", ToggleTabsCollapsed)
            .enabled(|_, cx| ShellLayout::get(cx).side_tabs)
            .toggled(|_, cx| ShellLayout::get(cx).tabs_collapsed),
        Command::new("preview.toggle", "Preview pane", TogglePreview)
            .short_name("Preview")
            .icon(IconName::PaneRight)
            .automation_id("commands.preview")
            .enabled(|scope, cx| {
                let tab = scope.tab.as_deref();
                let has_pane = tab.is_none_or(|tab| tab.leaves_preview(cx));
                // Without the pane it opens Quick Look.
                has_pane || !scope.selection(cx).is_empty()
            })
            .toggled(|scope, _| scope.preview_shown),
        Command::new("menu.context", "Context menu", ShowContextMenu).internal(),
        Command::new(offer::COMMAND, "Open Bex with Win+E", AcceptOffer).internal(),
        Command::new("nav.reveal", "Show in navigation pane", RevealInNavPane),
        Command::new("palette.open", "Command palette", OpenPalette).internal(),
        Command::new("pane.next", "Next pane", FocusNextPane).internal(),
        Command::new("pane.previous", "Previous pane", FocusPreviousPane).internal(),
        Command::new("focus.next", "Next control", FocusNext).internal(),
        Command::new("focus.previous", "Previous control", FocusPrevious).internal(),
        Command::new("overlay.dismiss", "Close", Dismiss).internal(),
        Command::new("dialog.confirm", "OK", ConfirmDialog).internal(),
        Command::new("movement.left", "Left", MoveLeft).internal(),
        Command::new("movement.right", "Right", MoveRight).internal(),
        Command::new("movement.up", "Up", MoveUp).internal(),
        Command::new("movement.down", "Down", MoveDown).internal(),
        Command::new("movement.first", "First", MoveFirst).internal(),
        Command::new("movement.last", "Last", MoveLast).internal(),
        Command::new("movement.activate", "Open", Activate).internal(),
        Command::new(
            "movement.activate_in_new_tab",
            "Open in new tab",
            ActivateInNewTab,
        )
        .internal(),
        Command::new("movement.expand", "Expand", Expand).internal(),
        Command::new("movement.collapse", "Collapse", Collapse).internal(),
        Command::new("movement.expand_all", "Expand all", ExpandAll).internal(),
        Command::new("nav.move_up", "Move up", MoveRowUp).internal(),
        Command::new("nav.move_down", "Move down", MoveRowDown).internal(),
    ];
    for command in commands {
        register_command(command, cx);
    }
    const TABS: [&str; 8] = [
        "tab.1", "tab.2", "tab.3", "tab.4", "tab.5", "tab.6", "tab.7", "tab.8",
    ];
    for (index, id) in TABS.into_iter().enumerate() {
        let name = format!("Tab {}", index + 1);
        register_command(Command::new(id, name, ActivateTab { index }).internal(), cx);
    }
    // One action for the 32 keys that move in a list. The table has them in this order.
    let moves = ListStep::ALL
        .into_iter()
        .flat_map(|to| ListMove::ALL.map(|how| MoveInList { to, how }));
    for (keys, action) in keymap::LIST_KEYS.iter().zip(moves) {
        register_command(
            Command::new(keys.command, "Move in list", action).internal(),
            cx,
        );
    }
}

fn register_text_commands(cx: &mut App) {
    use CaretStep::*;
    use EditText::*;
    let commands = [
        ("text.left", "Left", Move(Left)),
        ("text.right", "Right", Move(Right)),
        ("text.word_left", "Word left", Move(WordLeft)),
        ("text.word_right", "Word right", Move(WordRight)),
        ("text.start", "Start", Move(Start)),
        ("text.end", "End", Move(End)),
        ("text.select_left", "Select left", Select(Left)),
        ("text.select_right", "Select right", Select(Right)),
        (
            "text.select_word_left",
            "Select word left",
            Select(WordLeft),
        ),
        (
            "text.select_word_right",
            "Select word right",
            Select(WordRight),
        ),
        ("text.select_to_start", "Select to start", Select(Start)),
        ("text.select_to_end", "Select to end", Select(End)),
        ("text.select_all", "Select all", SelectAll),
        ("text.erase_left", "Backspace", Erase(Left)),
        ("text.erase_right", "Delete", Erase(Right)),
        ("text.erase_word_left", "Delete word left", Erase(WordLeft)),
        (
            "text.erase_word_right",
            "Delete word right",
            Erase(WordRight),
        ),
        ("text.cut", "Cut", Cut),
        ("text.copy", "Copy", Copy),
        ("text.paste", "Paste", Paste),
        ("text.undo", "Undo", Undo),
        ("text.redo", "Redo", Redo),
        ("text.menu", "Context menu", EditText::Menu),
    ];
    for (id, name, action) in commands {
        register_command(Command::new(id, name, action).internal(), cx);
    }
}

/// The context menu of every text field: what Windows has in its own.
fn show_text_menu(
    field: &Entity<TextField>,
    place: TextMenuPlace,
    window: &mut Window,
    cx: &mut App,
) {
    let (can_undo, is_empty, has_selection, may_leave) = {
        let field = field.read(cx);
        (
            field.can_undo(),
            field.text().is_empty(),
            !field.selection().is_empty(),
            !field.is_password(),
        )
    };
    let item =
        |id: &'static str, name: &'static str, command: &str, enabled: bool, action: EditText| {
            let field = field.downgrade();
            MenuItem::new(id, name)
                .shortcut(keymap::shortcut(command, cx))
                .disabled(!enabled)
                .on_choose(move |window, cx| {
                    if let Some(field) = field.upgrade() {
                        let handle = field.focus_handle(cx);
                        handle.dispatch_action(&action, window, cx);
                    }
                })
        };
    let entries = vec![
        item("undo", "Undo", "text.undo", can_undo, EditText::Undo)
            .icon(IconName::Undo)
            .into(),
        MenuEntry::Separator,
        item(
            "cut",
            "Cut",
            "text.cut",
            has_selection && may_leave,
            EditText::Cut,
        )
        .icon(IconName::Cut)
        .into(),
        item(
            "copy",
            "Copy",
            "text.copy",
            has_selection && may_leave,
            EditText::Copy,
        )
        .icon(IconName::Copy)
        .into(),
        item("paste", "Paste", "text.paste", true, EditText::Paste)
            .icon(IconName::Paste)
            .into(),
        item(
            "delete",
            "Delete",
            "text.erase_right",
            has_selection,
            EditText::Erase(CaretStep::Right),
        )
        .icon(IconName::Delete)
        .into(),
        MenuEntry::Separator,
        item(
            "selectall",
            "Select all",
            "text.select_all",
            !is_empty,
            EditText::SelectAll,
        )
        .into(),
    ];
    show_menu(
        entries,
        MenuOptions {
            name: "Context menu".into(),
            placement: Placement::At(place.position),
            by_keyboard: place.by_keyboard,
        },
        window,
        cx,
    );
}
