//! Cut, copy and paste, together with every other program on the computer.
//!
//! Windows' clipboard is the only truth: what is cut is whatever it says, also when Explorer or another window of Bex
//! did it. This module keeps a copy of the answer, because lists ask while they draw.

use std::{collections::HashSet, sync::Arc};

use bex_core::{LocalPath, Location};
use bex_ops::{Job, JobId, Outcome};
use bex_platform::{Changed, FileIntent, FilesOnClipboard, Owner, paths_as_text};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
    future::{Either, select},
};
use gpui::{App, Context, Entity, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::model::{self, Operations, OperationsEvent};

/// The window for Windows' own dialogs and for the clipboard.
pub(crate) fn owner(window: &Window) -> Owner {
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => Owner(handle.hwnd.get()),
        _ => Owner::NONE,
    }
}

/// Puts files on the clipboard, for Bex and every other program. False when there was nothing that can go there: only
/// files on disks and shares have a path that others understand.
pub fn copy_to_clipboard(items: &[Location], window: &Window, cx: &mut App) -> bool {
    put(items, FileIntent::Copy, window, cx)
}

/// The same, and pasting moves them. The files stay where they are until then.
pub fn cut_to_clipboard(items: &[Location], window: &Window, cx: &mut App) -> bool {
    put(items, FileIntent::Cut, window, cx)
}

fn put(items: &[Location], intent: FileIntent, window: &Window, cx: &mut App) -> bool {
    let Some(operations) = model::get(cx) else {
        return false;
    };
    let paths: Vec<_> = items.iter().filter_map(|at| at.local().cloned()).collect();
    if paths.is_empty() {
        return false;
    }
    let clipboard = operations.read(cx).services.clipboard.clone();
    let files = FilesOnClipboard { paths, intent };
    let done = clipboard.set_files(owner(window), &files);
    if let Err(error) = &done {
        log::warn!("cannot put files on the clipboard: {error}");
        say_busy(&operations, window, cx);
    } else {
        // The clipboard calls back too. Rows are dimmed without waiting for that.
        operations.update(cx, |operations, cx| {
            operations.on_clipboard(Some(files), cx)
        });
    }
    done.is_ok()
}

fn say_busy(operations: &Entity<Operations>, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    operations.update(cx, |operations, cx| {
        let text = "Another program is using the clipboard. Try again.";
        operations.say(text, Some(id), cx);
    });
}

/// Esc after a cut: nothing is cut any more. Does nothing when something else is on the clipboard by now.
pub fn forget_cut(window: &Window, cx: &mut App) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    if operations.read(cx).cut.is_empty() {
        return;
    }
    let clipboard = operations.read(cx).services.clipboard.clone();
    if let Err(error) = clipboard.take_back(owner(window)) {
        log::warn!("cannot empty the clipboard: {error}");
    }
}

/// "Copy as path": the paths in quotes, one per line.
pub fn copy_paths(items: &[Location], window: &Window, cx: &mut App) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let paths: Vec<&LocalPath> = items.iter().filter_map(Location::local).collect();
    let text = if paths.len() == items.len() {
        paths_as_text(paths)
    } else {
        let lines: Vec<_> = items.iter().map(Location::to_string).collect();
        lines.join("\n")
    };
    let clipboard = operations.read(cx).services.clipboard.clone();
    if let Err(error) = clipboard.set_text(owner(window), &text) {
        log::warn!("cannot put paths on the clipboard: {error}");
    }
}

/// Whether there are files to paste. From memory, so it is fine while drawing.
pub fn can_paste(cx: &App) -> bool {
    model::get(cx).is_some_and(|operations| operations.read(cx).can_paste)
}

/// Whether this item is cut, here or in another program. Lists draw such a row paler. From memory.
///
/// Subscribe to [`OperationsEvent::CutChanged`] to draw again when it changes.
pub fn is_cut(at: &Location, cx: &App) -> bool {
    let Some(operations) = model::get(cx) else {
        return false;
    };
    let cut = &operations.read(cx).cut;
    !cut.is_empty() && cut.contains(&at.folder_key())
}

/// Pastes the files on the clipboard into a folder: copies what was copied and moves what was cut, in Bex, in Explorer
/// or in any other program. Asks the clipboard on a worker, because the program that has the files can be slow.
pub fn paste(to: Location, window: &mut Window, cx: &mut App) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let (reply, answer) = oneshot::channel();
    let clipboard = operations.read(cx).services.clipboard.clone();
    clipboard.files(Box::new(move |files| {
        // The window can be gone by now.
        reply.send(files).ok();
    }));
    window
        .spawn(cx, async move |cx| {
            let files = match answer.await {
                Ok(Ok(Some(files))) => files,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    log::warn!("cannot read the clipboard: {error}");
                    cx.update(|window, cx| say_busy(&operations, window, cx))
                        .ok();
                    return;
                }
            };
            cx.update(|window, cx| paste_files(files, to, window, cx))
                .ok();
        })
        .detach();
}

fn paste_files(files: FilesOnClipboard, to: Location, window: &mut Window, cx: &mut App) {
    let items = files
        .paths
        .iter()
        .cloned()
        .map(Location::Local)
        .collect::<Vec<_>>();
    let sources = items.into_iter().map(Into::into).collect();
    match files.intent {
        FileIntent::Copy => {
            crate::copy(sources, to, window, cx);
        }
        FileIntent::Cut => {
            // Cut and pasted where they are: nothing to do, as in Explorer.
            if let Some(job) = crate::move_to(sources, to, window, cx)
                && let Some(operations) = model::get(cx)
            {
                operations.update(cx, |operations, _| operations.remember_paste(&job, files));
            }
        }
    }
}

impl Operations {
    fn remember_paste(&mut self, job: &Job, files: FilesOnClipboard) {
        self.pasted.insert(job.id(), files);
        // A move within a disk can be over already.
        if let Some(outcome) = job.outcome()
            && self.row(job.id()).is_none_or(|row| row.is_over())
        {
            self.cut_was_pasted(job.id(), &outcome);
        }
    }

    /// Files that were cut have been moved: the clipboard lets go of them, so that a second paste doesn't look for them.
    pub(crate) fn cut_was_pasted(&mut self, job: JobId, outcome: &Outcome) {
        let Some(files) = self.pasted.remove(&job) else {
            return;
        };
        if outcome.items > 0 {
            self.services.clipboard.files_were_moved(
                files,
                Box::new(|done| {
                    if let Err(error) = done {
                        log::warn!("cannot empty the clipboard: {error}");
                    }
                }),
            );
        }
    }

    /// Listens to the clipboard. Called once.
    pub(crate) fn follow_clipboard(&mut self, cx: &mut Context<Self>) {
        let clipboard = self.services.clipboard.clone();
        self.can_paste = clipboard.has_files();
        let (wake, mut changes) = mpsc::unbounded();
        let changed: Changed = Arc::new(move || {
            wake.unbounded_send(()).ok();
        });
        let registration = match clipboard.on_change(changed) {
            Ok(registration) => registration,
            Err(error) => {
                log::warn!("cannot follow the clipboard: {error}");
                return;
            }
        };
        let task = cx.spawn(async move |this, cx| {
            loop {
                // Whatever was there before Bex started counts too.
                let alive = this.update(cx, |operations: &mut Self, cx| {
                    operations.can_paste = clipboard.has_files();
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                let (reply, answer) = oneshot::channel();
                clipboard.cut_files(Box::new(move |files| {
                    reply.send(files).ok();
                }));
                // The answer can take seconds, and is of no use after another change.
                let changed = match select(answer, changes.next()).await {
                    Either::Left((files, _)) => {
                        let files = files.ok().and_then(|files| files.ok()).flatten();
                        let alive = this.update(cx, |operations: &mut Self, cx| {
                            operations.set_cut(files, cx);
                        });
                        if alive.is_err() {
                            break;
                        }
                        changes.next().await
                    }
                    Either::Right((changed, _)) => changed,
                };
                if changed.is_none() {
                    break;
                }
                // One copy can say so several times.
                while changes.try_recv().is_ok() {}
            }
        });
        self.clipboard = Some((registration, task));
    }

    fn on_clipboard(&mut self, files: Option<FilesOnClipboard>, cx: &mut Context<Self>) {
        self.can_paste = files.as_ref().is_some_and(|files| !files.paths.is_empty());
        self.set_cut(files, cx);
    }

    fn set_cut(&mut self, files: Option<FilesOnClipboard>, cx: &mut Context<Self>) {
        let cut: HashSet<_> = files
            .filter(|files| files.intent == FileIntent::Cut)
            .into_iter()
            .flat_map(|files| files.paths)
            .map(|path| Location::Local(path).folder_key())
            .collect();
        if cut != self.cut {
            self.cut = cut;
            cx.emit(OperationsEvent::CutChanged);
        }
        cx.notify();
    }
}
