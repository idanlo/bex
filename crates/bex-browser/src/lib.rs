//! The Files tab: list and icon views, selection, rename, clipboard, drag and drop, context menu, Home and This PC.
//!
//! ```ignore
//! bex_workbench::init(cx);
//! let services = BrowserServices { platform, backends, dirs, ops, archives, settings, state, views };
//! bex_browser::init(services, Ahead::default(), cx);
//! ```
//!
//! After that the workbench opens folders by itself: `Workbench::open_location(location, select, open_in, ..)` finds
//! the `files` kind, and everything about the current tab is in [`bex_workbench::TabItem`].
//!
//! # What others put in
//!
//! | Part | How |
//! | --- | --- |
//! | Quick Look (Space) | [`set_quick_look`] |
//! | The operations flyout and its dialogs | [`set_operations_ui`]. Without it this crate asks and reports with plain dialogs |
//! | The column header | `header::header` is the only place that draws it. A control reads [`FilesTab::columns`] and calls [`FilesTab::sort_by`] and [`FilesTab::set_column_width`] |
//! | Settings and state | `AppSettings` and `AppState` of the workbench. Open folders follow them by themselves |
//!
//! # Threads
//!
//! Everything here lives on the main thread, and nothing here waits. Listings, icons, type names, drives and jobs
//! answer on threads of their own and wake a task through a channel.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

mod addresses;
mod ahead;
mod clipboard;
mod commands;
mod context_menu;
mod drops;
mod extract;
mod header;
mod home;
mod icons;
mod keys;
mod list;
mod listing;
mod messages;
mod mouse;
mod nav;
mod places;
mod questions;
mod rename;
mod rows;
mod shared;
mod tab;
#[cfg(test)]
mod tests;
mod tips;
mod words;
mod work;

pub use ahead::Ahead;
pub use header::ColumnLayout;
pub use shared::{BrowserServices, QuickLook, set_quick_look, settings_changed};
pub use tab::{FilesTab, KIND};
pub use work::set_operations_ui;

use bex_ui::IconName;
use bex_workbench::{NewTabEntry, TabKind, TabRequest, register_tab_kind, set_default_tab};
use gpui::{App, AppContext as _};

/// Registers the `files` tab kind as the default tab, its commands, the sections Home, Pinned and This PC of the
/// navigation pane, and what the address bar understands.
///
/// Call it once, after `bex_workbench::init`. Quick: the drives and known folders are asked for on a worker thread.
/// `ahead` is what was read before there was an [`App`]: see [`Ahead::start`]. The default is nothing.
pub fn init(services: BrowserServices, ahead: Ahead, cx: &mut App) {
    shared::install(services, ahead, cx);
    commands::register(cx);
    rename::register(cx);
    work::register(cx);
    drops::register(cx);
    register_tab_kind(
        TabKind::new(KIND, 0, |request, workbench, window, cx| {
            let request = request.clone();
            Ok(cx.new(|cx| FilesTab::new(&request, workbench, window, cx)))
        })
        .serves(shared::is_listable)
        .entries(|_| {
            vec![NewTabEntry {
                id: "newfoldertab".into(),
                name: "New folder tab".into(),
                icon: IconName::Folder.into(),
                request: TabRequest::new(KIND),
            }]
        }),
        cx,
    );
    set_default_tab(TabRequest::new(KIND), cx);
    nav::register(cx);
    addresses::register(cx);
}
