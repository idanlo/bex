//! The Terminal tab: `bex-term`'s sessions drawn in a tab of `bex-workbench`.
//!
//! # Using it from another crate
//!
//! `bex-app` calls [`init`] after `bex_workbench::init`. That registers the kind of tab, its commands and its entries in
//! the new-tab menu, so most of Bex needs nothing from here: "Open in terminal" on a folder is a
//! [`TabRequest`] of kind [`KIND`] with a location, and `terminal.new` is a command like others.
//!
//! ```
//! use bex_core::path::LocalPath;
//! use bex_workbench::OpenIn;
//! use gpui::{App, Window};
//!
//! /// A terminal in a folder, with the default shell.
//! fn open_terminal_here(folder: LocalPath, window: &mut Window, cx: &mut App) {
//!     bex_terminal_ui::open(Some(folder), None, OpenIn::NewTab, window, cx);
//! }
//! ```
//!
//! The default shell, the text size and the warning before several lines are pasted are in `AppSettings`. For the default
//! shell, Settings offers [`shells`] and saves the `id`.
//!
//! Everything here is called on the main thread and returns at once. The shells of the computer are looked for on a
//! thread; [`shells`] is empty until then.
//!
//! # How it draws
//!
//! One element, [`grid`], paints the whole text. [`painter`] keeps what each row paints and works it out again only for
//! rows that changed. A tab asks for a frame when its session says that there is something new, when the person does
//! something, and for the blinking cursor, which rests after five seconds. Nothing else draws, so a quiet terminal uses
//! no CPU.
//!
//! While something is searched for and output arrives, the matches are counted again, at most four times a second. The
//! number is in the search box.
//!
//! # What it asks before it closes
//!
//! A shell that says when a command starts is believed. For the others, Windows is asked which programs run under the
//! shell: half a second after Enter, and after output, but at most every two seconds. So the answer is there when a tab
//! closes, which must not wait. Programs inside Linux are only known when they fill the screen.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

#![warn(missing_docs)]

mod bidi;
mod boxes;
mod colors;
mod grid;
mod input;
mod leaving;
mod mouse;
mod painter;
mod shells;
mod tab;
#[cfg(test)]
mod tests;

use std::time::Duration;

use bex_core::{Location, path::LocalPath};
use bex_term::{Shell, ShellKind};
use bex_ui::IconName;
use bex_workbench::{
    Command, CommandScope, MenuEntry, MenuItem, NewTabEntry, OpenIn, TabKind, TabRequest,
    Workbench, register_action, register_command, register_tab_kind,
};
use gpui::{App, AppContext as _, SharedString, Window, actions};
use serde_json::json;

pub use leaving::wait_for_shells;
pub use tab::TerminalTab;

actions!(
    terminal,
    [
        /// Opens a terminal in the folder of the current tab.
        NewTerminal,
        /// Opens a terminal in the selected folder, or in the folder of the current tab.
        OpenHere,
        /// Copies the selected text.
        Copy,
        /// Types what is on the clipboard.
        Paste,
        /// Puts the keyboard into the search box.
        Find,
        /// Empties the history and the screen, and keeps the prompt.
        Clear,
        /// Selects everything, with the history.
        SelectAll,
        /// Opens a folder tab where the shell is.
        OpenFolder,
    ]
);

/// The id of this kind of tab.
pub const KIND: &str = "terminal";

/// The first window has been drawn by then. A terminal that is opened earlier doesn't wait for it.
const LOOK_FOR_SHELLS_AFTER: Duration = Duration::from_millis(500);

/// Registers the terminal. Call it once, after `bex_workbench::init`. When Bex ends and no window is left, call
/// [`wait_for_shells`].
pub fn init(cx: &mut App) {
    shells::init(cx);
    register_tab_kind(
        TabKind::new(KIND, 100, |request, workbench, window, cx| {
            let state = request.state.as_ref();
            let shell = state
                .and_then(|state| state.get("shell")?.as_str())
                .map(ToOwned::to_owned);
            let is_here = state
                .and_then(|state| state.get("here")?.as_bool())
                .unwrap_or(false);
            let folder = match &request.location {
                Some(location) => folder_of(location),
                None if is_here => workbench
                    .upgrade()
                    .and_then(|workbench| current_folder(workbench.read(cx), cx)),
                None => None,
            };
            Ok(cx.new(|cx| TerminalTab::new(shell, folder, workbench, window, cx)))
        })
        .serves(|location| matches!(location, Location::Local(_)))
        .entries(|cx| {
            choices(cx)
                .into_iter()
                .map(|(id, name, request)| NewTabEntry {
                    id,
                    name,
                    icon: IconName::Terminal.into(),
                    request,
                })
                .collect()
        }),
        cx,
    );
    register_action(
        |_: &NewTerminal, workbench, window, cx| {
            let folder = current_folder(workbench.read(cx), cx);
            open(folder, None, OpenIn::NewTab, window, cx);
        },
        cx,
    );
    register_action(
        |_: &OpenHere, workbench, window, cx| {
            let scope = workbench.read(cx).command_scope(window, cx);
            let folder = folder_for(&scope, cx);
            open(folder, None, OpenIn::NewTab, window, cx);
        },
        cx,
    );
    register_commands(cx);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(LOOK_FOR_SHELLS_AFTER).await;
        cx.update(shells::look_for);
    })
    .detach();
}

fn register_commands(cx: &mut App) {
    let terminal = |scope: &CommandScope| scope.tab_as::<TerminalTab>();
    let in_terminal = move |scope: &CommandScope, _: &App| terminal(scope).is_some();
    let commands = [
        Command::new("terminal.new", "New terminal", NewTerminal)
            .icon(IconName::Add)
            .automation_id("commands.newterminal"),
        Command::new("terminal.open_here", "Open in terminal", OpenHere)
            .icon(IconName::Terminal)
            .enabled(|scope, cx| {
                scope.tab_as::<TerminalTab>().is_none() && folder_for(scope, cx).is_some()
            }),
        Command::new("terminal.copy", "Copy", Copy)
            .icon(IconName::Copy)
            .enabled(move |scope, cx| {
                terminal(scope).is_some_and(|tab| tab.read(cx).screen.has_selection())
            }),
        Command::new("terminal.paste", "Paste", Paste)
            .icon(IconName::Paste)
            .enabled(move |scope, cx| terminal(scope).is_some_and(|tab| !tab.read(cx).has_ended())),
        Command::new("terminal.find", "Find…", Find)
            .icon(IconName::Search)
            .enabled(in_terminal),
        Command::new("terminal.select_all", "Select all", SelectAll)
            .icon(IconName::SelectAll)
            .enabled(in_terminal),
        Command::new("terminal.clear", "Clear", Clear)
            .icon(IconName::Clear)
            .enabled(in_terminal),
        Command::new("terminal.open_folder", "Open folder", OpenFolder)
            .icon(IconName::FolderOpen)
            .enabled(in_terminal),
    ];
    for command in commands {
        register_command(command, cx);
    }
}

/// Opens a terminal.
///
/// Without a folder it starts in the person's home folder, and without a shell it is the one from Settings. A shell that
/// isn't there gives that one too. Shells have the ids of [`shells`].
pub fn open(
    folder: Option<LocalPath>,
    shell: Option<&str>,
    open_in: OpenIn,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workbench) = Workbench::of(window, cx) else {
        return;
    };
    let request = request(folder, shell);
    workbench.update(cx, |workbench, cx| {
        workbench.open(request, open_in, window, cx);
    });
}

/// What [`open`] opens, for a menu entry or an [`AddressResolver`](bex_workbench::AddressResolver).
pub fn request(folder: Option<LocalPath>, shell: Option<&str>) -> TabRequest {
    let mut request = TabRequest::new(KIND);
    request.location = folder.map(Location::Local);
    match shell {
        Some(shell) => request.state(json!({ "shell": shell })),
        None => request,
    }
}

/// The terminal that a word in the address bar means: `cmd`, `powershell`, `pwsh`, `bash`, `wsl`. `current` is where the tab is.
pub fn request_for_address(text: &str, current: Option<&Location>, cx: &App) -> Option<TabRequest> {
    let word = text.trim().to_ascii_lowercase();
    let word = word.strip_suffix(".exe").unwrap_or(&word);
    let shell = match word {
        "cmd" | "powershell" | "pwsh" => word.to_owned(),
        "wsl" => shells(cx)
            .iter()
            .find(|shell| shell.id.starts_with("wsl:"))?
            .id
            .clone(),
        // Without Git for Windows it is a program like any other: Windows has a `bash.exe` that starts Linux.
        "bash" => shells(cx)
            .iter()
            .find(|shell| shell.kind == ShellKind::GitBash)?
            .id
            .clone(),
        _ => return None,
    };
    Some(request(current.and_then(folder_of), Some(&shell)))
}

/// The shells of this computer, the best first: the choices for Settings. Empty in the first second after the start.
pub fn shells(cx: &App) -> &[Shell] {
    shells::known(cx).unwrap_or_default()
}

/// Calls `then` with the shells of this computer once they are known, and again if they change.
pub fn on_shells(then: impl Fn(&[Shell], &mut App) + 'static, cx: &mut App) {
    shells::on_change(then, cx);
}

/// The folder a terminal opens in for a place: the place itself, or the folder of an archive. Others, such as S3, have
/// none.
fn folder_of(location: &Location) -> Option<LocalPath> {
    match location {
        Location::Local(path) => Some(path.clone()),
        Location::Archive { file, .. } => folder_of(&file.parent()?),
        _ => None,
    }
}

fn current_folder(workbench: &Workbench, cx: &App) -> Option<LocalPath> {
    folder_of(&workbench.active_tab()?.location(cx)?)
}

/// The selected folder, drive or share, or else the folder that the tab shows.
fn folder_for(scope: &CommandScope, cx: &App) -> Option<LocalPath> {
    let selected = scope.selection(cx).single();
    selected
        .filter(|item| item.entry.kind.is_container())
        .and_then(|item| folder_of(&item.location))
        .or_else(|| folder_of(&scope.location(cx)?))
}

/// The id, the name and the request for each shell. They open in the folder of the tab that is in front then.
fn choices(cx: &App) -> Vec<(SharedString, SharedString, TabRequest)> {
    let here =
        |shell: Option<&str>| TabRequest::with_state(KIND, json!({ "shell": shell, "here": true }));
    let shells = shells(cx);
    if shells.is_empty() {
        return vec![("newterminal".into(), "Terminal".into(), here(None))];
    }
    shells
        .iter()
        .map(|shell| {
            (
                format!("new-{}", shell.id).into(),
                shell.name.clone().into(),
                here(Some(&shell.id)),
            )
        })
        .collect()
}

/// The menu beside "New terminal".
fn shell_menu(cx: &App) -> Vec<MenuEntry> {
    choices(cx)
        .into_iter()
        .map(|(id, name, request)| {
            MenuItem::new(id, name)
                .icon(IconName::Terminal)
                .on_choose(move |window, cx| {
                    if let Some(workbench) = Workbench::of(window, cx) {
                        workbench.update(cx, |workbench, cx| {
                            workbench.open(request.clone(), OpenIn::NewTab, window, cx);
                        });
                    }
                })
                .into()
        })
        .collect()
}
