//! The preview pane (Alt+P) and Quick Look (Space).
//!
//! Both show the same thing: what is selected in the current tab. They share one [`Previews`] per window, which holds the
//! pipeline of `bex-preview` and follows the selection, so opening Quick Look on a file that the pane already shows costs
//! nothing. Whichever is in front decides at what size things are drawn.
//!
//! # For whoever puts Bex together
//!
//! Call [`init`] after `bex_workbench::init`. It fills the window's preview slot and registers `files.quick_look` and the
//! commands of Quick Look; their keys are in the table of `bex-workbench`. The kind of tab that shows files has to do two
//! things: answer `TabItem::selection`, and emit `TabEvent::Selection` when it changes, or when the size or the time of a
//! selected file does. Then the shown file is loaded again.
//!
//! ```no_run
//! # fn start(backends: bex_core::Backends, services: bex_platform::Services, cx: &mut gpui::App) {
//! bex_preview_ui::init(bex_preview_ui::Environment { backends, services }, cx);
//! // Lets the next files be loaded before they are selected. `offset` is in rows of the screen from the focused one.
//! bex_preview_ui::provide_neighbours(|tab, offset, cx| {
//!     let _ = (tab, offset, cx); // tab.view().downcast::<FilesTab>() ...
//!     None
//! }, cx);
//! # }
//! ```
//!
//! | To | Call |
//! | --- | --- |
//! | Show or hide the pane | [`toggle_pane`] |
//! | Open or close Quick Look for the selection | [`toggle_quick_look`], [`open_quick_look`], [`close_quick_look`], [`is_quick_look_open`] |
//! | Turn the page of what is shown | [`next_page`], [`previous_page`] |
//! | Let go of the shown file, before it is replaced or its drive removed | [`close_files`] |
//!
//! # Inside
//!
//! | Module | Holds |
//! | --- | --- |
//! | `previews` | What is previewed in a window: the session of `bex-preview`, the selection, icons |
//! | `pane`, `quick_look` | The two frames: header, facts, footer, keys |
//! | `stage` | What is between them: one file for every kind of content |
//! | `web` | The browser control for HTML, on a thread of its own |
//! | `beside` | The style sheets, pictures and fonts that a page has in its folder |
//! | `playback`, `sounds`, `tags` | What plays, the sound before and after it, and the form for its tags |
//! | `forms`, `text_edit` | What the forms for tags and for a text have in common, and the text of a file while it is edited |
//! | [`demo`] | `bex.exe --preview <folder>`, a window to try all of it |
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

#![warn(missing_docs)]

mod actions;
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only the browser control asks")
)]
mod beside;
pub mod demo;
mod forms;
mod pane;
mod playback;
mod previews;
mod quick_look;
mod slider;
mod sounds;
mod stage;
mod syntax;
mod tags;
mod text_edit;
mod web;
#[cfg(windows)]
mod win;
mod words;

pub use actions::ToggleQuickLook;
pub use previews::{Environment, Previews};
pub use quick_look::{close_quick_look, is_quick_look_open, open_quick_look, toggle_quick_look};
pub use stage::RowTabs;

use bex_workbench::{
    CloseDecision, OnWait, SelectedItem, ShellLayout, TabHandle, Workbench, register_action,
    register_preview,
};
use gpui::{App, Window};

/// Adds the pane, Quick Look and their commands to every window. Call it once, after `bex_workbench::init`.
pub fn init(environment: Environment, cx: &mut App) {
    previews::set_up(environment, cx);
    register_preview(pane::PreviewPane::new, cx);
    actions::register(cx);
    bex_workbench::register_close_guard(20, ask_before_closing, cx);
    register_action(
        |_: &ToggleQuickLook, _, window, cx| toggle_quick_look(window, cx),
        cx,
    );
}

/// The window closes while tags or a text have been changed.
fn ask_before_closing(
    workbench: &gpui::Entity<Workbench>,
    _: &mut Window,
    cx: &mut App,
) -> CloseDecision {
    let previews = Previews::existing(workbench, cx);
    let Some(previews) = previews.filter(|previews| previews.read(cx).has_unsaved(cx)) else {
        return CloseDecision::Close;
    };
    let previews = previews.read(cx);
    let is_text = previews.text_form().is_some();
    match previews.edited_name(cx) {
        // While Bex starts again for an update, all windows wait for one answer, and saving may need a second one.
        Some(name) if is_text && workbench.read(cx).is_restarting() => CloseDecision::Ask {
            title: "Close without saving?".into(),
            message: format!("The changes to “{name}” aren't saved.").into(),
            confirm: "Close without saving".into(),
        },
        Some(name) if is_text => CloseDecision::AskOrWait {
            title: format!("Save changes to “{name}”?").into(),
            message: "They are lost if you don't save them.".into(),
            wait: "Save".into(),
            on_wait: OnWait(save_and_close),
            confirm: "Don't save".into(),
            stay: "Cancel".into(),
        },
        Some(name) => CloseDecision::Ask {
            title: "Close without saving the tags?".into(),
            message: format!("The changes to the tags of “{name}” aren't saved.").into(),
            confirm: "Close without saving".into(),
        },
        None => CloseDecision::Close,
    }
}

fn save_and_close(window: &mut Window, cx: &mut App) {
    if let Some(previews) = Previews::of_window(window, cx) {
        previews.update(cx, |previews, cx| {
            previews.save_and(forms::Then::CloseWindow, cx);
        });
    }
}

/// Says how to find the items around the selected one, so that they can be loaded ahead.
///
/// `item_at(tab, offset, cx)` is the item `offset` rows below the focused one, or above it when negative, in the order on
/// the screen. It is asked for two rows in each direction after every key press, and answers from memory.
pub fn provide_neighbours(
    item_at: impl Fn(&dyn TabHandle, isize, &App) -> Option<SelectedItem> + 'static,
    cx: &mut App,
) {
    previews::set_neighbours(item_at, cx);
}

/// Says how to open an item that is listed in the preview of a folder or an archive, after a double-click on it.
///
/// `open(tab, item, window, cx)` opens a file as the tab's own list would, and goes to a folder. It returns whether the tab
/// can do that.
pub fn provide_open(
    open: impl Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    previews::set_open_item(open, cx);
}

/// Says how to drag a file that is listed in the preview of an archive.
///
/// `drag(tab, item, window, cx)` is called while the left button is down. It returns whether the tab can do that.
pub fn provide_drag(
    drag: impl Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    previews::set_drag_item(drag, cx);
}

/// Says how to select an item in a tab's list, for the player's previous and next.
///
/// `select(tab, item, window, cx)` moves the selection there and scrolls to it. It returns whether the tab can do that.
pub fn provide_select(
    select: impl Fn(&dyn TabHandle, SelectedItem, &mut Window, &mut App) -> bool + 'static,
    cx: &mut App,
) {
    previews::set_select_item(select, cx);
}

/// Says how to tell something in the status bar for a moment: "Tags saved."
pub fn provide_status(say: impl Fn(gpui::SharedString, &mut App) + 'static, cx: &mut App) {
    previews::set_say(say, cx);
}

/// Lets the rows in the preview of a folder or an archive act like those of a list: a press selects one, and the menu, the
/// commands and the keys are those of the tab that `tabs` makes for it. Without this a click only opens and closes folders.
///
/// In Quick Look the list behind it keeps the keyboard, and rows are not selected.
pub fn provide_row_tabs(tabs: impl RowTabs + 'static, cx: &mut App) {
    previews::set_row_tabs(tabs, cx);
}

/// Shows or hides the preview pane, in every window.
pub fn toggle_pane(cx: &mut App) {
    ShellLayout::update(cx, |layout| layout.preview = !layout.preview);
}

/// Goes to the next page or slide of what is shown, or down by a screenful where there are no pages.
pub fn next_page(window: &mut Window, cx: &mut App) {
    turn(1, window, cx);
}

/// Goes to the previous page or slide of what is shown.
pub fn previous_page(window: &mut Window, cx: &mut App) {
    turn(-1, window, cx);
}

fn turn(by: isize, window: &mut Window, cx: &mut App) {
    if let Some(previews) = Previews::of_window(window, cx)
        && let Some(stage) = previews.read(cx).leading_stage()
    {
        stage.update(cx, |stage, cx| stage.turn_page(by, cx));
    }
}

/// Stops showing the current file and closes it. It is shown again when it is selected again, or with
/// `TabEvent::Selection` when it has changed.
pub fn close_files(window: &mut Window, cx: &mut App) {
    if let Some(previews) = Previews::of_window(window, cx) {
        previews.update(cx, |previews, cx| previews.close_files(cx));
    }
}

/// The workbench of a window, if it has one.
pub(crate) fn workbench(window: &Window, cx: &App) -> Option<gpui::Entity<Workbench>> {
    Workbench::of(window, cx)
}
