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
//! | A key for it | a line in [`keymap::DEFAULT_KEYS`] | nothing: the key is found by the command's id |
//! | A part of the navigation pane | an entity that implements [`NavSection`] | [`register_nav_section`] |
//! | Something in the status bar | any view | [`register_status_item`] |
//! | The preview pane | a focusable view | [`register_preview`] |
//! | An action for the whole window | a function | [`register_action`] |
//! | Something above the window | a view that is a [`gpui::ManagedView`] | nothing: call [`show_overlay`], [`show_menu`] or [`show_dialog`] |
//!
//! A whole feature crate, small. `crates/bex-app/src/placeholder.rs` is a longer one, with a history, breadcrumbs, menus,
//! a dialog and sections of the navigation pane.
//!
//! ```no_run
//! use bex_ui::{ControlExt as _, IconName, IconSource};
//! use bex_workbench::{
//!     Address, BarItem, Command, CommandBarLayout, NewTabEntry, TabEvent, TabItem, TabKind, TabRequest,
//!     context, register_command, register_tab_kind,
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
//!     fn address(&self, _: &App) -> Option<Address> {
//!         None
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
//!         TabKind::new("storage", 200, |_state, _workbench, _window, cx| {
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
//! # Drawing
//!
//! Every pane is an entity of its own and is drawn from cache until it is notified. Nothing here redraws by itself, so
//! a window that nobody touches uses no CPU. Keep it that way: subscribe to [`WorkbenchEvent`] and notify only for what
//! your view shows.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

pub mod actions;
mod caption;
mod command;
mod command_bar;
pub mod keymap;
mod layout;
mod navigation_pane;
mod navigation_row;
mod overlay;
mod registry;
mod status_bar;
mod tab;
mod tab_strip;
#[cfg(test)]
mod tests;
mod window;
mod workbench;

pub use command::{BarItem, BarMenu, Command, CommandBarLayout, CommandScope, MenuBuilder};
pub use keymap::context;
pub use layout::ShellLayout;
pub use navigation_pane::{NavNode, NavSection, OpenIn};
pub use overlay::{
    Dialog, DialogAnswer, Menu, MenuEntry, MenuItem, MenuItemKind, MenuOptions, OverlayId,
    OverlayMotion, OverlayOptions, OverlayStack, Placement, show_dialog, show_menu, show_overlay,
};
pub use registry::{
    StatusItem, StatusSide, ViewFactory, register_action, register_command, register_nav_section,
    register_preview, register_recent_locations, register_status_item, register_tab_kind,
    set_default_tab,
};
pub use tab::{
    Address, CloseDecision, Crumb, NavigateTo, Navigation, NewTabEntry, StatusText, TabEvent,
    TabHandle, TabItem, TabKind, TabRequest,
};
pub use window::{WindowRequest, open_window};
pub use workbench::{Pane, TabPosition, Workbench, WorkbenchEvent};

use bex_ui::{IconName, TooltipLayer};
use gpui::App;

use crate::{actions::*, registry::Registry};

/// Prepares the workbench. Call it once, after `bex_ui::Theme::init` and before any other crate's `init`.
pub fn init(cx: &mut App) {
    cx.set_global(Registry::default());
    cx.set_global(ShellLayout::default());
    register_shell_commands(cx);

    // Any key puts the tooltip away. Esc does only that, if there is one.
    cx.intercept_keystrokes(|event, window, cx| {
        let had_tooltip =
            TooltipLayer::of(window, cx).update(cx, |tooltip, cx| tooltip.dismiss(cx));
        if had_tooltip && event.keystroke.key == "escape" {
            cx.stop_propagation();
        }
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
        Command::new("search.focus", "Search", FocusSearch).icon(IconName::Search),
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
        Command::new("tabs.side", "Tabs on the side", ToggleSideTabs)
            .icon(IconName::PaneLeft)
            .toggled(|_, cx| ShellLayout::get(cx).side_tabs),
        Command::new("tabs.collapse", "Collapse side tabs", ToggleTabsCollapsed)
            .enabled(|_, cx| ShellLayout::get(cx).side_tabs)
            .toggled(|_, cx| ShellLayout::get(cx).tabs_collapsed),
        Command::new("preview.toggle", "Preview pane", TogglePreview)
            .short_name("Preview")
            .icon(IconName::PaneRight)
            .automation_id("commands.preview")
            .toggled(|_, cx| ShellLayout::get(cx).preview),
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
}
