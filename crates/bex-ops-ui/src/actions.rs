//! What other crates call. Every function returns at once and may be called from any handler on the main thread.
//!
//! They take the items, the place and the window it happens in: the window is where a question appears and where the
//! result is told. Nothing here knows who calls.

use std::{cell::OnceCell, collections::HashMap};

use bex_core::{Location, Name, NameRef, Scheme};
use bex_ops::{Engine, Job, JobId, Request, Source};
use bex_platform::{DriveKind, Recyclable, RecycleBin};
use bex_ui::{TextField, TextFieldEvent};
use bex_workbench::{Dialog, DialogAnswer, show_dialog};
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
        operations.follow(job, window, cx);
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

/// Deletes items. Asks first where the person has to be asked: before deleting for good, where there is no Recycle Bin,
/// and always when [`confirm_recycle`] says so.
pub fn delete(items: Vec<Source>, how: Deletion, window: &mut Window, cx: &mut App) {
    if items.is_empty() {
        return;
    }
    let Some(operations) = model::get(cx) else {
        return;
    };
    if how == Deletion::Permanent {
        ask_before_deleting(items, None, window, cx);
        return;
    }
    let operations = operations.read(cx);
    let confirm = operations.confirm_recycle;
    let bin = operations.services.recycle_bin.clone();
    let places = operations.services.places.clone();
    // Whether a drive has a bin, and how much it takes, is a question to the drive.
    let sorted = cx.background_spawn(async move { sort_for_bin(&*bin, &*places, items) });
    window
        .spawn(cx, async move |cx| {
            let ForBin { fits, not } = sorted.await;
            cx.update(|window, cx| {
                if !fits.is_empty() {
                    if confirm {
                        ask_before_recycling(fits, window, cx);
                    } else {
                        start(Request::recycle(fits), window, cx);
                    }
                }
                // Over the other question, if there is one: it is the one that must not be missed.
                if let Some((items, why)) = not {
                    ask_before_deleting(items, Some(why), window, cx);
                }
            })
            .ok();
        })
        .detach();
}

/// Whether to ask before things go to the Recycle Bin. Off at first, as in Windows.
pub fn confirm_recycle(ask: bool, cx: &mut App) {
    if let Some(operations) = model::get(cx) {
        operations.update(cx, |operations, _| operations.confirm_recycle = ask);
    }
}

/// What the Recycle Bin takes, and the rest with the reason.
struct ForBin {
    fits: Vec<Source>,
    not: Option<(Vec<Source>, NoBin)>,
}

/// Which items the Recycle Bin takes. **Blocks.**
///
/// Windows must never see a file that is larger than the bin: it refuses it at first, and can then try again by itself
/// and delete it for good. So such files are taken out here, before anything is deleted, and only they are asked about.
///
/// For each folder only the largest file is looked at: when that one fits, so do those beside it. When it doesn't, every
/// one is looked at, because the reason can be its own, such as a name the shell can't open. How much is in a folder is
/// not known without counting: there the engine has to notice.
fn sort_for_bin(
    bin: &dyn RecycleBin,
    places: &dyn bex_platform::Places,
    items: Vec<Source>,
) -> ForBin {
    let networks = OnceCell::new();
    let verdict = |at: &Location| -> Option<NoBin> {
        let Some(path) = at.local() else {
            return Some(NoBin::S3);
        };
        match bin.can_recycle(path) {
            Ok(Recyclable::Yes) => None,
            Ok(Recyclable::TooLarge) => Some(NoBin::TooLarge),
            Ok(Recyclable::NoBin) if path.server().is_some() => Some(NoBin::Network),
            Ok(Recyclable::NoBin) => {
                let networks = networks.get_or_init(|| {
                    places
                        .drives()
                        .into_iter()
                        .filter(|drive| drive.kind == DriveKind::Network)
                        .map(|drive| text::disk_of(&Location::Local(drive.root)))
                        .collect::<Vec<_>>()
                });
                Some(if networks.contains(&text::disk_of(at)) {
                    NoBin::Network
                } else {
                    NoBin::Drive
                })
            }
            // Then the engine finds out, and says what is wrong with this item.
            Err(error) => {
                log::warn!("cannot tell whether {at} has a Recycle Bin: {error}");
                None
            }
        }
    };
    let size = |item: &Source| match &item.entry {
        Some(entry) if !entry.kind.is_container() => entry.size,
        _ => 0,
    };
    let mut folders: Vec<Vec<Source>> = Vec::new();
    let mut folder_of = HashMap::new();
    for item in items {
        let parent = item.at.parent().map(|parent| parent.folder_key());
        let at = *folder_of.entry(parent).or_insert_with(|| {
            folders.push(Vec::new());
            folders.len() - 1
        });
        folders[at].push(item);
    }
    let mut fits = Vec::new();
    let mut not: Option<(Vec<Source>, NoBin)> = None;
    for items in folders {
        let known = items.iter().all(|item| item.entry.is_some());
        let all_fit = known
            && items
                .iter()
                .max_by_key(|item| size(item))
                .is_some_and(|largest| verdict(&largest.at).is_none());
        for item in items {
            let why = if all_fit { None } else { verdict(&item.at) };
            match (why, &mut not) {
                (None, _) => fits.push(item),
                (Some(why), Some((items, first))) => {
                    items.push(item);
                    if why != *first {
                        *first = NoBin::Several;
                    }
                }
                (Some(why), not) => *not = Some((vec![item], why)),
            }
        }
    }
    ForBin { fits, not }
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

fn ask_before_deleting(items: Vec<Source>, why: Option<NoBin>, window: &mut Window, cx: &mut App) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let chosen: Vec<_> = items.iter().map(|item| item.at.clone()).collect();
    let (title, message) =
        text::delete_question(&chosen, known_size(&items), why, &operations.read(cx).words);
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

fn ask_before_recycling(items: Vec<Source>, window: &mut Window, cx: &mut App) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let what = match items.as_slice() {
        [only] => text::quoted(&only.at),
        items => text::items(items.len() as u64, &operations.read(cx).words),
    };
    let dialog = Dialog::new(
        "delete",
        format!("Move {what} to the Recycle Bin?"),
        "Move to Recycle Bin",
    )
    .on_answer(move |answer, window, cx| {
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

/// Undoes the latest operation of the program. False when there is nothing to undo.
pub fn undo(window: &Window, cx: &mut App) -> bool {
    with(window, cx, |operations, window, cx| {
        operations.undo(None, Some(window), cx)
    })
    .unwrap_or_default()
}

/// Undoes this one, also when others came after it.
pub fn undo_job(job: JobId, window: &Window, cx: &mut App) -> bool {
    with(window, cx, |operations, window, cx| {
        operations.undo(Some(job), Some(window), cx)
    })
    .unwrap_or_default()
}

/// Does again what was undone last. False when nothing was.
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

#[cfg(test)]
mod tests {
    use bex_core::{Entry, Error, JobCtl, LocalPath, Result};
    use bex_platform::{Recycled, Services};

    use super::*;

    /// A bin that takes 100 bytes at most, on `C:` only, and nothing whose name ends with a dot.
    struct SmallBin;

    impl RecycleBin for SmallBin {
        fn can_recycle(&self, path: &LocalPath) -> Result<Recyclable> {
            let name = path.display().to_string();
            Ok(if !name.contains("/disk/") || name.ends_with('.') {
                Recyclable::NoBin
            } else if name.contains("large") {
                Recyclable::TooLarge
            } else {
                Recyclable::Yes
            })
        }
        fn recycle(&self, _: &[LocalPath], _: &JobCtl) -> Result<Vec<Recycled>> {
            Err(Error::unsupported())
        }
        fn restore(&self, _: &[Recycled]) -> Result<Vec<Result<()>>> {
            Err(Error::unsupported())
        }
    }

    fn file(at: &str, size: u64) -> Source {
        let at = Location::parse(at).expect("a path");
        let name = at.file_name().expect("a name");
        Source {
            entry: Some(Entry::file(name, size)),
            at,
        }
    }

    fn sort(items: Vec<Source>) -> (Vec<String>, Vec<String>, Option<NoBin>) {
        let names = |items: &[Source]| items.iter().map(|item| text::name(&item.at)).collect();
        let sorted = sort_for_bin(&SmallBin, &*Services::fallback().places, items);
        let fits = names(&sorted.fits);
        match sorted.not {
            Some((items, why)) => (fits, names(&items), Some(why)),
            None => (fits, Vec::new(), None),
        }
    }

    #[test]
    fn only_the_file_that_is_too_large_is_asked_about() {
        let items = vec![
            file("/disk/a.txt", 5),
            file("/disk/large.iso", 5000),
            file("/disk/b.txt", 6),
        ];
        let (fits, not, why) = sort(items);
        assert_eq!(fits, ["a.txt", "b.txt"]);
        assert_eq!(not, ["large.iso"]);
        assert_eq!(why, Some(NoBin::TooLarge));
    }

    #[test]
    fn an_odd_name_says_nothing_about_the_files_beside_it() {
        let (fits, not, why) = sort(vec![file("/disk/odd.", 900), file("/disk/a.txt", 5)]);
        assert_eq!(fits, ["a.txt"]);
        assert_eq!(not, ["odd."]);
        assert_eq!(why, Some(NoBin::Drive));
    }

    #[test]
    fn a_size_nobody_has_read_is_looked_at() {
        let mut large = file("/disk/large.iso", 0);
        large.entry = None;
        let (fits, not, _) = sort(vec![file("/disk/a.txt", 5), large]);
        assert_eq!(
            (fits, not),
            (vec!["a.txt".into()], vec!["large.iso".into()])
        );
    }

    #[test]
    fn different_reasons_are_not_told_as_one() {
        let (fits, not, why) = sort(vec![file("/disk/large.iso", 5000), file("/stick/a.txt", 5)]);
        assert!(fits.is_empty());
        assert_eq!(not.len(), 2);
        assert_eq!(why, Some(NoBin::Several));
    }
}
