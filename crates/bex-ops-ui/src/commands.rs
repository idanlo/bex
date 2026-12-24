//! The commands of `docs/design/ux-spec.md` that change files, for every tab that says where it is and what is selected.
//!
//! Their keys are in the table of `bex-workbench`. A tab with a list can handle an action itself, closer to the
//! keyboard: the Files tab renames in the row instead of in a dialog.

use bex_core::Location;
use bex_ops::{Source, is_whole_drive};
use bex_ui::IconName;
use bex_workbench::{
    Command, CommandScope, TabSelection, Workbench, register_action, register_command,
};
use gpui::{App, Entity, Window, actions};

use crate::{Deletion, actions as act, clipboard, model, text};

actions!(
    operations,
    [
        /// Cuts the selected files.
        Cut,
        /// Copies the selected files to the clipboard.
        Copy,
        /// Pastes the files on the clipboard into this folder.
        Paste,
        /// Copies the paths of the selected files as text.
        CopyPath,
        /// Asks for another name for the selected files.
        Rename,
        /// Moves the selected files to the Recycle Bin.
        Delete,
        /// Deletes the selected files for good, after a question.
        DeletePermanently,
        /// Makes a folder here.
        NewFolder,
        /// Undoes the latest operation.
        Undo,
        /// Does again what was undone.
        Redo,
        /// Opens or closes the list of operations.
        ShowOperations,
    ]
);

/// Something is selected, and it is somewhere that has files.
fn has_files(scope: &CommandScope, cx: &App) -> bool {
    scope.selection(cx).count > 0 && scope.location(cx).as_ref().is_some_and(act::can_hold_files)
}

/// The same, and no whole drive or share among it: those are never moved, renamed or deleted.
fn can_take_away(scope: &CommandScope, cx: &App) -> bool {
    has_files(scope, cx) && !has_whole_drive(scope.selection(cx))
}

fn has_whole_drive(selection: TabSelection) -> bool {
    let items = selection.items();
    items.iter().any(|item| is_whole_drive(&item.location))
}

/// The place can take files.
fn takes_files(scope: &CommandScope, cx: &App) -> bool {
    scope.location(cx).as_ref().is_some_and(act::can_hold_files)
}

fn selection(workbench: &Entity<Workbench>, cx: &App) -> TabSelection {
    workbench
        .read(cx)
        .active_tab()
        .map(|tab| tab.selection(cx))
        .unwrap_or_default()
}

fn sources(workbench: &Entity<Workbench>, cx: &App) -> Vec<Source> {
    let selection = selection(workbench, cx);
    if selection.count == 0 {
        return Vec::new();
    }
    selection
        .items()
        .into_iter()
        .map(|item| Source::new(item.location, item.entry))
        .collect()
}

/// What Cut, Rename and Delete are about. Nothing when that has a whole drive in it: their keys work without asking
/// whether the command is on.
fn to_take_away(workbench: &Entity<Workbench>, cx: &App) -> Vec<Source> {
    match has_whole_drive(selection(workbench, cx)) {
        true => Vec::new(),
        false => sources(workbench, cx),
    }
}

fn delete(workbench: &Entity<Workbench>, how: Deletion, window: &mut Window, cx: &mut App) {
    let warning = selection(workbench, cx).warning;
    act::delete_after_warning(to_take_away(workbench, cx), how, warning, window, cx);
}

fn places(workbench: &Entity<Workbench>, cx: &App) -> Vec<Location> {
    sources(workbench, cx)
        .into_iter()
        .map(|item| item.at)
        .collect()
}

fn location(workbench: &Entity<Workbench>, cx: &App) -> Option<Location> {
    workbench.read(cx).active_tab()?.location(cx)
}

type Run = fn(&Entity<Workbench>, &mut Window, &mut App);

fn command<A: gpui::Action>(command: Command, _: A, run: Run, cx: &mut App) {
    register_command(command, cx);
    register_action::<A>(
        move |_, workbench, window, cx| run(workbench, window, cx),
        cx,
    );
}

pub(crate) fn init(cx: &mut App) {
    command(
        Command::new("files.cut", "Cut", Cut)
            .icon(IconName::Cut)
            .enabled(can_take_away),
        Cut,
        |workbench, window, cx| {
            let items = to_take_away(workbench, cx);
            let places: Vec<_> = items.into_iter().map(|item| item.at).collect();
            if !places.is_empty() {
                clipboard::cut_to_clipboard(&places, window, cx);
            }
        },
        cx,
    );
    command(
        Command::new("files.copy", "Copy", Copy)
            .icon(IconName::Copy)
            .enabled(has_files),
        Copy,
        |workbench, window, cx| {
            clipboard::copy_to_clipboard(&places(workbench, cx), window, cx);
        },
        cx,
    );
    command(
        Command::new("files.paste", "Paste", Paste)
            .icon(IconName::Paste)
            .enabled(|scope, cx| takes_files(scope, cx) && clipboard::can_paste(cx)),
        Paste,
        |workbench, window, cx| {
            if let Some(to) = location(workbench, cx) {
                clipboard::paste(to, window, cx);
            }
        },
        cx,
    );
    command(
        Command::new("files.copy_path", "Copy as path", CopyPath)
            .icon(IconName::Link)
            .enabled(has_files),
        CopyPath,
        |workbench, window, cx| {
            clipboard::copy_paths(&places(workbench, cx), window, cx);
        },
        cx,
    );
    command(
        Command::new("files.rename", "Rename", Rename)
            .icon(IconName::Rename)
            .enabled(can_take_away),
        Rename,
        |workbench, window, cx| act::ask_for_name(to_take_away(workbench, cx), window, cx),
        cx,
    );
    command(
        Command::new("files.delete", "Delete", Delete)
            .icon(IconName::Delete)
            .enabled(can_take_away),
        Delete,
        |workbench, window, cx| {
            delete(workbench, Deletion::ToRecycleBin, window, cx);
        },
        cx,
    );
    command(
        Command::new(
            "files.delete_permanently",
            "Delete permanently",
            DeletePermanently,
        )
        .icon(IconName::Delete)
        .enabled(can_take_away),
        DeletePermanently,
        |workbench, window, cx| {
            delete(workbench, Deletion::Permanent, window, cx);
        },
        cx,
    );
    command(
        Command::new("files.new_folder", "New folder", NewFolder)
            .icon(IconName::NewFolder)
            .enabled(takes_files),
        NewFolder,
        |workbench, window, cx| {
            if let Some(inside) = location(workbench, cx) {
                act::new_folder(inside, window, cx);
            }
        },
        cx,
    );
    command(
        Command::new("files.undo", "Undo", Undo)
            .icon(IconName::Undo)
            .enabled(|_, cx| next(cx, true).is_some())
            .name_when(|_, cx| text::undo_command(next(cx, true)).into()),
        Undo,
        |_, window, cx| {
            act::undo(window, cx);
        },
        cx,
    );
    command(
        Command::new("files.redo", "Redo", Redo)
            .enabled(|_, cx| next(cx, false).is_some())
            .name_when(|_, cx| text::redo_command(next(cx, false)).into()),
        Redo,
        |_, window, cx| {
            act::redo(window, cx);
        },
        cx,
    );
    command(
        Command::new("operations.show", "File operations", ShowOperations).enabled(|_, cx| {
            model::get(cx).is_some_and(|operations| operations.read(cx).rows().next().is_some())
        }),
        ShowOperations,
        |_, window, cx| crate::show_operations(window, cx),
        cx,
    );
}

/// What Ctrl+Z or Ctrl+Y would take back.
fn next(cx: &App, undo: bool) -> Option<bex_ops::JobKind> {
    let operations = model::get(cx)?;
    let engine = &operations.read(cx).engine;
    let next = if undo {
        engine.next_undo()
    } else {
        engine.next_redo()
    };
    next.map(|next| next.kind)
}
