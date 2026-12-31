//! The Files tab: list and icon views, selection, rename, clipboard, drag and drop, context menu, Home and This PC.
//!
//! ```ignore
//! bex_workbench::init(cx);
//! let services = BrowserServices { platform, backends, dirs, ops, archives, settings, state, views };
//! bex_browser::init(services, cx);
//! ```
//!
//! At the start of Bex, [`Ahead::start`] reads the first folder and the drives on another thread while GPUI starts, and
//! [`Ahead::hand_over`] gives them to `init`: the first window then opens with its rows. It is optional.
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
//! | More entries for the folders and drives of the navigation pane | [`set_place_menu`] |
//! | What only the owner of S3 places knows | [`set_elsewhere`] |
//! | The rows of a folder in the preview | [`FilesTab::behind`]: a list that nobody sees, for the item that was pressed |
//! | Settings and state | `AppSettings` and `AppState` of the workbench. Open folders follow them by themselves |
//!
//! # Threads
//!
//! Everything here lives on the main thread, and nothing here waits. Listings, icons, type names, drives and jobs
//! answer on threads of their own and wake a task through a channel.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

mod ahead;
mod clipboard;
mod commands;
mod context_menu;
mod drag_out;
mod drops;
mod elsewhere;
mod extract;
mod grid;
mod groups;
mod header;
mod home;
mod icons;
mod in_preview;
mod kept;
mod keys;
mod list;
mod listing;
mod locked;
mod look_ahead;
mod messages;
mod mouse;
mod nav;
mod network;
mod objects;
mod pictures;
mod pins;
mod places;
mod questions;
mod recents;
mod recycle_bin;
mod rename;
mod rows;
mod search;
mod shared;
mod tab;
#[cfg(test)]
mod tests;
mod tips;
mod words;
mod work;

pub use ahead::Ahead;
pub use elsewhere::{Elsewhere, Notice, Trouble, set_elsewhere};
pub use shared::{
    BrowserServices, PlaceMenu, QuickLook, set_place_menu, set_quick_look, settings_changed,
};
pub use tab::{FilesTab, KIND};
pub use work::{say, set_operations_ui};

use bex_ui::IconName;
use bex_workbench::{
    NewTabEntry, TabKind, TabRequest, register_tab_kind, set_default_tab, setting_is_obeyed,
};
use gpui::{App, AppContext as _};

/// Registers the `files` tab kind as the default tab, its commands, and the sections Home, Pinned and This PC of the
/// navigation pane. What the address bar understands is `bex_workbench::init_addresses`.
///
/// Call it once, after `bex_workbench::init`. Quick: the drives and known folders are asked for on a worker thread.
/// What was read before there was an [`App`] is handed over before this: see [`Ahead`].
pub fn init(services: BrowserServices, cx: &mut App) {
    shared::install(services, cx);
    commands::register(cx);
    rename::register(cx);
    work::register(cx);
    drops::register(cx);
    network::register(cx);
    recycle_bin::register(cx);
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
    setting_is_obeyed("confirm_recycle", cx);
    nav::register(cx);
    pins::register(cx);
}
