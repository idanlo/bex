//! Everything a person sees of copying, moving, deleting and renaming: the operations flyout, the questions, the line in
//! the status bar, undo, and the clipboard.
//!
//! The work itself is `bex-ops`, with one engine for the whole program. This crate starts jobs in it for whoever asks,
//! shows how far every job in it is, and carries questions and answers between the two.
//!
//! # Setting it up
//!
//! Once, after `bex_workbench::init` and before the first window:
//!
//! ```no_run
//! # fn start(cx: &mut gpui::App) {
//! let services = bex_platform::Services::new();
//! let backends = bex_core::Backends::new();
//! bex_platform::register_disks(&backends);
//! let engine = bex_ops::Engine::new(bex_ops::Setup::new(backends, &services, None));
//! bex_ops_ui::init(&services, &engine, cx);
//! # }
//! ```
//!
//! That registers the commands `files.cut`, `.copy`, `.paste`, `.copy_path`, `.rename`, `.delete`,
//! `.delete_permanently`, `.new_folder`, `.undo` and `.redo`, which work in every tab that has a location and a
//! selection, the two status bar items, and the question before the last window closes.
//!
//! # Doing something
//!
//! Call a function, with the items, the place, and the window it happens in. Everything that follows is taken care of:
//! progress, questions, failures, the result and its "Undo".
//!
//! ```no_run
//! # use bex_core::Location;
//! # use bex_ops::Source;
//! # fn dropped(items: Vec<Source>, folder: Location, window: &mut gpui::Window, cx: &mut gpui::App) {
//! bex_ops_ui::copy(items, folder, window, cx);
//! # }
//! ```
//!
//! | | |
//! | --- | --- |
//! | [`copy`], [`move_to`], [`paste`] | Into a folder |
//! | [`delete`] | To the Recycle Bin or for good, with every question that needs |
//! | [`rename`], [`rename_many`], [`name_problem`] | Asks about a changed extension |
//! | [`new_folder`], [`new_file`] | With a number when the name is taken |
//! | [`copy_to_clipboard`], [`cut_to_clipboard`], [`copy_paths`], [`forget_cut`] | Shared with Explorer |
//! | [`undo`], [`redo`], [`undo_job`] | Fifty steps for all windows together |
//! | [`engine`], [`start`] | Anything else the engine can do, such as extracting |
//! | [`follow`] | A job that was started in the engine without this crate |
//!
//! All of them are for the main thread, and all return at once.
//!
//! # Following it
//!
//! Subscribe to [`operations`] for [`OperationsEvent`]: `Finished` says which folders changed and what was made, and
//! `CutChanged` that rows have to be drawn paler or no longer. [`is_cut`] answers that per row, from memory.
#![warn(missing_docs)]

mod actions;
mod clipboard;
mod close;
/// The commands' actions, for a tab that wants to handle one itself.
pub mod commands;
mod conflict;
pub mod demo;
mod flyout;
mod link;
mod model;
mod problems;
mod questions;
mod status;
#[cfg(test)]
mod tests;
mod text;

use bex_ops::Engine;
use bex_platform::Services;
use gpui::{App, Window};

pub use actions::{
    Deletion, can_hold_files, confirm_recycle, copy, delete, engine, follow, move_to, name_problem,
    new_file, new_folder, operations, redo, rename, rename_many, start, undo, undo_job,
};
pub use clipboard::{
    can_paste, copy_paths, copy_to_clipboard, cut_to_clipboard, forget_cut, is_cut, paste,
};
pub use model::{Operations, OperationsEvent};

/// Prepares everything. Call it once, after `bex_workbench::init` and before the first window opens.
///
/// Every job of `engine` shows up, also one that another crate starts.
pub fn init(services: &Services, engine: &Engine, cx: &mut App) {
    model::init(services, engine, cx);
    if let Some(operations) = model::get(cx) {
        operations.update(cx, |operations, cx| operations.follow_clipboard(cx));
    }
    status::init(cx);
    commands::init(cx);
    close::init(cx);
}

/// Opens the list of operations in this window. Nothing opens while there is none.
pub fn show_operations(window: &mut Window, cx: &mut App) {
    let by = if window.last_input_was_keyboard() {
        flyout::OpenedBy::Keyboard
    } else {
        flyout::OpenedBy::Pointer
    };
    // It is called from inside the views that would have to be looked at.
    window.defer(cx, move |window, cx| status::show_flyout(by, window, cx));
}
