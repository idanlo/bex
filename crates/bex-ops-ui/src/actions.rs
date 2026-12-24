//! What other crates call. Every function returns at once and may be called from any handler on the main thread.
//!
//! They take the items, the place and the window it happens in: the window is where a question appears and where the
//! result is told. Nothing here knows who calls.

use bex_core::{Location, Name, NameRef, Scheme};
use bex_ops::{Engine, Job, JobId, Request, Source};
use bex_ui::{TextField, TextFieldEvent};
use bex_workbench::{AppSettings, Dialog, DialogAnswer, show_dialog};
use gpui::{App, AppContext as _, Entity, Focusable as _, SharedString, Window};

use crate::{
    model::{self, Operations},
    text::{self, NoBin},
};

/// How to delete.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Deletion {
    /// To the Recycle Bin. Where there is none, the person is asked whether to delete for good.
    #[default]
    ToRecycleBin,
    /// For good. Always asks first.
    Permanent,
}

fn with<R>(
    window: &Window,
    cx: &mut App,
    act: impl FnOnce(&mut Operations, gpui::WindowId, &mut gpui::Context<Operations>) -> R,
) -> Option<R> {
    let operations = model::get(cx);
    if operations.is_none() {
        log::error!("bex_ops_ui::init has not been called: the operation is not started");
    }
    let id = window.window_handle().window_id();
    Some(operations?.update(cx, |operations, cx| act(operations, id, cx)))
}

/// The engine, for work that other crates run in it: `bex-archive` extracts through [`Engine::run`]. Such a job shows
/// up in the flyout by itself.
pub fn engine(cx: &App) -> Option<Engine> {
    Some(model::get(cx)?.read(cx).engine.clone())
}

/// The operations of this program, to observe or to subscribe to [`OperationsEvent`](crate::OperationsEvent).
pub fn operations(cx: &App) -> Option<Entity<Operations>> {
    model::get(cx)
}

/// Starts any request the engine knows, with everything the person sees of it.
///
/// `None` only when [`init`](crate::init) was not called.
pub fn start(request: Request, window: &Window, cx: &mut App) -> Option<Job> {
    with(window, cx, |operations, window, cx| {
        operations.start(request, Some(window), cx)
    })
}

/// Takes over a job that another crate started in [`engine`]: its progress, its questions, in this window, and what is said
/// at the end. Without this call it shows up as well, in the window that is active when it starts.
pub fn follow(job: &Job, window: &Window, cx: &mut App) {
    with(window, cx, |operations, window, cx| {
        operations.take_over(job, window, cx);
    });
}

/// Copies items into a folder. Into the folder they are in, they become `report - Copy.pdf`.
pub fn copy(items: Vec<Source>, to: Location, window: &Window, cx: &mut App) -> Option<Job> {
    if items.is_empty() {
        return None;
    }
    start(Request::copy(items, to), window, cx)
}

/// Moves items into a folder. Items that are in it already stay as they are.
pub fn move_to(items: Vec<Source>, to: Location, window: &Window, cx: &mut App) -> Option<Job> {
    let items: Vec<_> = items
        .into_iter()
        .filter(|item| !item.at.parent().is_some_and(|parent| parent.is_same(&to)))
        .collect();
    if items.is_empty() {
        return None;
    }
    start(Request::move_to(items, to), window, cx)
}

/// Deletes items. Asks first when the settings say so, and always before anything is deleted for good.
///
/// Only the disk knows whether it has a Recycle Bin and how much that takes, so the engine finds out. What the bin takes
/// goes there at once, and one question comes up for the rest.
pub fn delete(items: Vec<Source>, how: Deletion, window: &mut Window, cx: &mut App) {
    delete_after_warning(items, how, None, window, cx);
}

/// The same with something the person has to be told first. With that there is always a question.
pub(crate) fn delete_after_warning(
    items: Vec<Source>,
    how: Deletion,
    warning: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    if items.is_empty() {
        return;
    }
    let is_in_s3 = items.iter().all(|item| item.at.scheme() == Scheme::S3);
    match how {
        Deletion::Permanent => ask_before_deleting(items, None, warning, window, cx),
        // That is known without asking anybody.
        Deletion::ToRecycleBin if is_in_s3 => {
            ask_before_deleting(items, Some(NoBin::S3), warning, window, cx);
        }
        Deletion::ToRecycleBin if AppSettings::get(cx).confirm_recycle || warning.is_some() => {
            ask_before_recycling(items, warning, window, cx);
        }
        Deletion::ToRecycleBin => {
            start(Request::recycle(items), window, cx);
        }
    }
}

/// The size of all of it, when every item is a file whose size is known. A folder would have to be counted first.
fn known_size(items: &[Source]) -> Option<u64> {
    items
        .iter()
        .map(|item| match &item.entry {
            Some(entry) if !entry.kind.is_container() => Some(entry.size),
            _ => None,
        })
        .sum()
}

fn ask_before_deleting(
    items: Vec<Source>,
    why: Option<NoBin>,
    warning: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let chosen: Vec<_> = items.iter().map(|item| item.at.clone()).collect();
    let (title, message) =
        text::delete_question(&chosen, known_size(&items), why, &operations.read(cx).words);
    let message = match warning {
        Some(warning) => format!("{warning} {message}"),
        None => message,
    };
    let dialog = Dialog::new("delete", title, "Delete permanently")
        .message(message)
        .start_on_cancel()
        .on_answer(move |answer, window, cx| {
            if answer == DialogAnswer::Primary {
                start(Request::delete(items), window, cx);
            }
        });
    show_dialog(dialog, window, cx);
}

fn ask_before_recycling(
    items: Vec<Source>,
    warning: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let what = match items.as_slice() {
        [only] => text::quoted(&only.at),
        items => text::items(items.len() as u64, &operations.read(cx).words),
    };
    let mut dialog = Dialog::new(
        "delete",
        format!("Move {what} to the Recycle Bin?"),
        "Move to Recycle Bin",
    );
    if let Some(warning) = warning {
        dialog = dialog.message(warning).start_on_cancel();
    }
    let dialog = dialog.on_answer(move |answer, window, cx| {
        if answer == DialogAnswer::Primary {
            start(Request::recycle(items), window, cx);
        }
    });
    show_dialog(dialog, window, cx);
}

/// Why a name can't be used, in words for the tooltip under the field: "A file name can't contain any of these: …".
/// `None` when it can.
pub fn name_problem(name: &str) -> Option<SharedString> {
    use bex_core::name::NameProblem as P;
    let problem = NameRef::new(name).problem()?;
    Some(match problem {
        P::Empty => "Type a name.".into(),
        P::BadCharacter => "A file name can't contain any of these: \\ / : * ? \" < > |".into(),
        P::Reserved => format!("“{name}” isn't a name Windows allows.").into(),
        P::TrailingDotOrSpace => "A file name can't end with a dot or a space.".into(),
        P::TooLong => "This name is too long.".into(),
    })
}

/// Gives an item another name.
///
/// Asks first when that changes the extension of a file. Nothing happens when the name is the one it has. Check what the
/// person types with [`name_problem`] before.
pub fn rename(item: Source, name: Name, window: &mut Window, cx: &mut App) {
    let Some(old) = item.at.file_name() else {
        return;
    };
    if old == name {
        return;
    }
    let is_file = item
        .entry
        .as_ref()
        .is_none_or(|entry| !entry.kind.is_container());
    let extension = |name: &Name| String::from_utf8_lossy(name.as_ref().extension()).into_owned();
    let (from, to) = (extension(&old), extension(&name));
    if !is_file || from.eq_ignore_ascii_case(&to) || from.is_empty() {
        start(Request::rename(item, name), window, cx);
        return;
    }
    let title = if to.is_empty() {
        format!("Remove the extension .{from}?")
    } else {
        format!("Change the extension from .{from} to .{to}?")
    };
    let change = if to.is_empty() { "Remove" } else { "Change" };
    let dialog = Dialog::new("extension", title, change)
        .message("The file might open in a different app, or not at all.")
        .secondary(format!("Keep .{from}"))
        .on_answer(move |answer, window, cx| {
            let name = match answer {
                DialogAnswer::Primary => name,
                DialogAnswer::Secondary => {
                    let (stem, _) = name.as_ref().split_for_rename();
                    let stem = stem.display().into_owned();
                    NameRef::new(&format!("{stem}.{from}")).to_name()
                }
                DialogAnswer::Cancel => return,
            };
            if Some(&name) != item.at.file_name().as_ref() {
                start(Request::rename(item, name), window, cx);
            }
        });
    show_dialog(dialog, window, cx);
}

/// Gives several items the same name with numbers behind it: `Photo (1).jpg`, `Photo (2).jpg`. Each keeps its extension.
pub fn rename_many(items: Vec<Source>, name: &str, window: &Window, cx: &mut App) -> Option<Job> {
    if items.is_empty() {
        return None;
    }
    let items = items.into_iter().enumerate().map(|(index, item)| {
        let extension = item
            .at
            .file_name()
            .filter(|_| {
                item.entry
                    .as_ref()
                    .is_none_or(|entry| !entry.kind.is_container())
            })
            .map(|old| old.as_ref().split_for_rename().1.display().into_owned())
            .unwrap_or_default();
        let name = format!("{name} ({}){extension}", index + 1);
        (item, NameRef::new(&name).to_name())
    });
    start(Request::rename_many(items), window, cx)
}

/// Asks for the new name in a dialog, for places that have no list to type it in.
pub fn ask_for_name(items: Vec<Source>, window: &mut Window, cx: &mut App) {
    let Some(first) = items.first() else {
        return;
    };
    let Some(old) = first.at.file_name() else {
        return;
    };
    let several = items.len() > 1;
    let is_file = first
        .entry
        .as_ref()
        .is_none_or(|entry| !entry.kind.is_container());
    let shown = old.display().into_owned();
    let stem = match is_file {
        true => old.as_ref().split_for_rename().0.display().len(),
        false => shown.len(),
    };
    let start_with = if several {
        shown[..stem].to_owned()
    } else {
        shown
    };
    let title = match several {
        true => format!("Rename {} items", items.len()),
        false => format!("Rename “{start_with}”"),
    };
    ask_name(
        &title,
        "Rename",
        start_with,
        stem,
        window,
        cx,
        move |name, window, cx| {
            if several {
                rename_many(items, name, window, cx);
            } else if let Some(item) = items.into_iter().next() {
                rename(item, NameRef::new(name).to_name(), window, cx);
            }
        },
    );
}

/// A dialog with a field for a name. A name that Windows doesn't allow keeps it from being answered.
pub(crate) fn ask_name(
    title: &str,
    button: &'static str,
    text: String,
    selected: usize,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&str, &mut Window, &mut App) + 'static,
) {
    let field = cx.new(|cx| TextField::new("name", "Name", window, cx).with_text(text));
    field.update(cx, |field, cx| field.select(0..selected, cx));
    cx.subscribe(&field, |field, event, cx| {
        if matches!(event, TextFieldEvent::Changed) {
            field.update(cx, |field, cx| {
                let error = name_problem(field.text());
                field.set_error(error, cx);
            });
        }
    })
    .detach();
    let focus = field.focus_handle(cx);
    let (heading, answered) = (title.to_owned(), field.clone());
    let dialog = Dialog::new("rename", title.to_owned(), button)
        .content(field)
        .on_answer(move |answer, window, cx| {
            if answer != DialogAnswer::Primary {
                return;
            }
            let name = answered.read(cx).text().clone();
            if name_problem(&name).is_some() {
                // The dialog is gone by now. It comes back with what was typed.
                let end = name.len();
                ask_name(&heading, button, name.to_string(), end, window, cx, then);
            } else {
                then(&name, window, cx);
            }
        });
    show_dialog(dialog, window, cx);
    window.focus(&focus, cx);
}

/// Makes a folder called "New folder", with a number if there is one. To let the person name it at once, wait for
/// [`OperationsEvent::Finished`](crate::OperationsEvent::Finished) of the returned job: `outcome.results` says where it
/// is.
pub fn new_folder(inside: Location, window: &Window, cx: &mut App) -> Option<Job> {
    let name = NameRef::new("New folder").to_name();
    start(Request::new_folder(inside, name), window, cx)
}

/// Makes an empty file with this name, with a number if there is one: "New Text Document.txt".
pub fn new_file(inside: Location, name: &str, window: &Window, cx: &mut App) -> Option<Job> {
    let name = NameRef::new(name).to_name();
    start(Request::new_file(inside, name), window, cx)
}

/// Undoes the latest operation of the program, or says why that one can't be undone. False when there is nothing to undo,
/// and when it comes before anybody can have read that. False also while another undo or redo runs: then this one follows
/// by itself as soon as that one has worked, and shows up like every job.
pub fn undo(window: &Window, cx: &mut App) -> bool {
    with(window, cx, |operations, window, cx| {
        operations.undo(None, Some(window), cx)
    })
    .unwrap_or_default()
}

/// Undoes this one, also when others came after it. False as for [`undo`].
pub fn undo_job(job: JobId, window: &Window, cx: &mut App) -> bool {
    with(window, cx, |operations, window, cx| {
        operations.undo(Some(job), Some(window), cx)
    })
    .unwrap_or_default()
}

/// Does again what was undone last. False as for [`undo`].
pub fn redo(window: &Window, cx: &mut App) -> bool {
    with(window, cx, |operations, window, cx| {
        operations.redo(Some(window), cx)
    })
    .unwrap_or_default()
}

/// Whether files can be put here at all, as far as the kind of place says. Home, This PC and archives can't take any.
pub fn can_hold_files(at: &Location) -> bool {
    matches!(at.scheme(), Scheme::Local | Scheme::S3)
}
