//! Cut, copy and paste, here and to and from other programs.

use std::{collections::HashSet, sync::Arc};

use bex_core::{Location, path::LocalPath};
use bex_ops::{OnConflict, Request};
use bex_platform::{Clipboard, FileIntent, FilesOnClipboard, Registration, paths_as_text};
use bex_workbench::TabItem as _;
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{App, Context, Window};

use crate::{commands::owner_of, shared::Shared, tab::FilesTab, work::Then};

/// Puts paths on the clipboard the way Explorer does, in quotation marks.
pub(crate) fn copy_as_path(paths: &[LocalPath], window: &Window, cx: &App) {
    let clipboard = &Shared::of(cx).services.platform.clipboard;
    if let Err(error) = clipboard.set_text(owner_of(window), &paths_as_text(paths)) {
        log::warn!("cannot copy as path: {error}");
    }
}

/// What is on the clipboard, as far as lists show it.
pub(crate) struct OnClipboard {
    clipboard: Arc<dyn Clipboard>,
    has_files: bool,
    /// What was copied in S3 or in an archive. Windows' clipboard only takes files with a path, so this is for Bex
    /// alone, until anything else is copied anywhere.
    ours: Vec<Location>,
    /// Folders with the names of files in them that were cut, here or anywhere.
    cut: Vec<(LocalPath, HashSet<Vec<u8>>)>,
    _changes: Option<Registration>,
}

impl OnClipboard {
    pub fn new(clipboard: Arc<dyn Clipboard>, cx: &mut Context<Self>) -> Self {
        let (changed, mut changes) = mpsc::unbounded();
        // What is there already counts as a change.
        changed.unbounded_send(()).ok();
        let registration = clipboard
            .on_change(Arc::new(move || _ = changed.unbounded_send(())))
            .inspect_err(|error| log::debug!("no news from the clipboard: {error}"))
            .ok();
        cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                while changes.try_recv().is_ok() {}
                let Ok(files) = this.update(cx, |this, cx| {
                    this.has_files = this.clipboard.has_files();
                    this.ours.clear();
                    cx.notify();
                    ask(&*this.clipboard)
                }) else {
                    break;
                };
                let files = files.await.ok().flatten();
                let told = this.update(cx, |this, cx| {
                    this.cut = cut_files(files);
                    cx.notify();
                });
                if told.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            clipboard,
            has_files: false,
            ours: Vec::new(),
            cut: Vec::new(),
            _changes: registration,
        }
    }

    pub fn has_files(&self) -> bool {
        self.has_files || !self.ours.is_empty()
    }

    pub fn has_cut(&self) -> bool {
        !self.cut.is_empty()
    }

    /// The names of the files in a folder that were cut.
    pub fn cut_in(&self, folder: &Location) -> Option<&HashSet<Vec<u8>>> {
        let folder = folder.local()?;
        let (_, names) = self.cut.iter().find(|(cut, _)| cut.is_same(folder))?;
        Some(names)
    }
}

fn ask(clipboard: &dyn Clipboard) -> oneshot::Receiver<Option<FilesOnClipboard>> {
    let (reply, files) = oneshot::channel();
    clipboard.files(Box::new(move |files| {
        reply.send(files.ok().flatten()).ok();
    }));
    files
}

fn cut_files(files: Option<FilesOnClipboard>) -> Vec<(LocalPath, HashSet<Vec<u8>>)> {
    let mut cut: Vec<(LocalPath, HashSet<Vec<u8>>)> = Vec::new();
    let files = files.filter(|files| files.intent == FileIntent::Cut);
    for path in files.iter().flat_map(|files| &files.paths) {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        let name = name.as_bytes().to_vec();
        match cut.iter_mut().find(|(known, _)| known.is_same(&folder)) {
            Some((_, names)) => _ = names.insert(name),
            None => cut.push((folder, HashSet::from([name]))),
        }
    }
    cut
}

impl FilesTab {
    /// The paths of what is selected, on Home as well.
    pub(crate) fn chosen_paths(&self, cx: &gpui::App) -> Vec<LocalPath> {
        let items = self.selection(cx).items();
        items
            .into_iter()
            .filter_map(|item| match item.location {
                Location::Local(path) => Some(path),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn copy_files(
        &mut self,
        intent: FileIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The key comes here whatever the command says: a share or a drive that was cut could be pasted anywhere.
        if intent == FileIntent::Cut && self.changeable().is_none() {
            return;
        }
        let mut ours = self.chosen_elsewhere(cx);
        if let Location::Archive { .. } = self.place() {
            let items = self.selection(cx).items();
            ours.extend(items.into_iter().map(|item| item.location));
        }
        if !ours.is_empty() {
            if intent == FileIntent::Copy {
                let clipboard = Shared::of(cx).clipboard.clone();
                clipboard.update(cx, |clipboard, cx| {
                    clipboard.ours = ours;
                    cx.notify();
                });
                cx.emit(bex_workbench::TabEvent::Commands);
            }
            return;
        }
        let paths = self.chosen_paths(cx);
        if paths.is_empty() {
            return;
        }
        let clipboard = &Shared::of(cx).services.platform.clipboard;
        let files = FilesOnClipboard { paths, intent };
        if let Err(error) = clipboard.set_files(owner_of(window), &files) {
            log::warn!("cannot copy: {error}");
        }
    }

    pub(crate) fn copy_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut paths = self.chosen_paths(cx);
        if paths.is_empty() {
            // Nothing is selected: the folder itself, as its menu says.
            paths.extend(self.place().local().cloned());
        }
        copy_as_path(&paths, window, cx);
    }

    /// Puts the files on the clipboard into a folder.
    pub(crate) fn paste(&mut self, into: Location, window: &mut Window, cx: &mut Context<Self>) {
        let ours = Shared::of(cx).clipboard.read(cx).ours.clone();
        if let (Some(Location::Archive { .. }), Location::Local(folder)) = (ours.first(), &into) {
            // Not a copy like the others: taking them out one by one unpacks what is packed together again and again.
            return self.extract_items(ours, folder.clone(), window, cx);
        }
        if !ours.is_empty() {
            let request = Request::copy(ours, into).on_conflict(OnConflict::Ask);
            return self.start(request, Then::Select, window, cx);
        }
        let files = ask(&*Shared::of(cx).services.platform.clipboard);
        cx.spawn(async move |this, cx| {
            let Ok(Some(files)) = files.await else {
                return;
            };
            this.update(cx, |tab, cx| {
                tab.in_window(cx, move |tab, window, cx| {
                    tab.put(files, into, window, cx);
                });
            })
            .ok();
        })
        .detach();
    }

    /// Copies or moves files into a folder.
    pub(crate) fn put(
        &mut self,
        mut files: FilesOnClipboard,
        into: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = match files.intent {
            FileIntent::Copy => Request::copy(locations(&files.paths), into),
            FileIntent::Cut => {
                // Moving something to where it is does nothing.
                files.paths.retain(|path| {
                    let folder = path.parent().map(Location::Local);
                    !folder.is_some_and(|folder| folder.is_same(&into))
                });
                Request::move_to(locations(&files.paths), into)
            }
        };
        if files.paths.is_empty() {
            return;
        }
        let request = request.on_conflict(OnConflict::Ask);
        self.start(request, Then::Pasted(files), window, cx);
    }

    /// Esc after a cut. Returns whether there was one.
    pub(crate) fn cancel_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !Shared::of(cx).clipboard.read(cx).has_cut() {
            return false;
        }
        let clipboard = &Shared::of(cx).services.platform.clipboard;
        if let Err(error) = clipboard.take_back(owner_of(window)) {
            log::debug!("the clipboard stays as it is: {error}");
        }
        true
    }
}

fn locations(paths: &[LocalPath]) -> Vec<Location> {
    paths.iter().cloned().map(Location::Local).collect()
}
