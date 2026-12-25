//! Cut, copy and paste, here and to and from other programs.

use std::{collections::HashSet, sync::Arc};

use bex_core::{Error, Location, path::LocalPath};
use bex_ops::{OnConflict, Request};
use bex_platform::{Clipboard, FileIntent, FilesOnClipboard, Pasted, Registration, paths_as_text};
use bex_workbench::TabItem as _;
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
    future::{Either, select},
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
    /// A picture or text, which can be pasted as a new file.
    has_content: bool,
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
            let mut changed = changes.next().await;
            while changed.is_some() {
                while changes.try_recv().is_ok() {}
                let Ok(cut) = this.update(cx, |this, cx| {
                    this.has_files = this.clipboard.has_files();
                    this.has_content = this.clipboard.has_picture() || this.clipboard.has_text();
                    this.ours.clear();
                    cx.notify();
                    ask_cut(&*this.clipboard)
                }) else {
                    break;
                };
                // The answer can take seconds. Paste goes on and off meanwhile, so the next change doesn't wait for it.
                let files = match select(cut, changes.next()).await {
                    Either::Left((files, _)) => files.ok().flatten(),
                    Either::Right((another, _)) => {
                        changed = another;
                        continue;
                    }
                };
                let told = this.update(cx, |this, cx| {
                    this.cut = cut_files(files);
                    cx.notify();
                });
                if told.is_err() {
                    break;
                }
                changed = changes.next().await;
            }
        })
        .detach();
        Self {
            clipboard,
            has_files: false,
            has_content: false,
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

fn ask_cut(clipboard: &dyn Clipboard) -> oneshot::Receiver<Option<FilesOnClipboard>> {
    let (reply, files) = oneshot::channel();
    clipboard.cut_files(Box::new(move |files| {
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

    /// Whether what is on the clipboard can go into a folder. A picture or text only becomes a file on a disk.
    pub(crate) fn can_paste(&self, into: &Location, cx: &App) -> bool {
        let clipboard = Shared::of(cx).clipboard.read(cx);
        let makes_file = into.local().is_some() && self.writable().is_some();
        clipboard.has_files() || clipboard.has_content && makes_file
    }

    /// Puts the files on the clipboard into a folder, or makes one of the picture or text there.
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
            let Ok(files) = files.await else {
                return;
            };
            this.update(cx, |tab, cx| {
                tab.in_window(cx, move |tab, window, cx| match files {
                    Some(files) => tab.put(files, into, window, cx),
                    None => tab.paste_content(into, window, cx),
                });
            })
            .ok();
        })
        .detach();
    }

    /// Makes a file of the picture or text on the clipboard. The program it is from may take a while to hand it over,
    /// so the job waits for that.
    fn paste_content(&mut self, into: Location, window: &mut Window, cx: &mut Context<Self>) {
        const PICTURE: &str = "Pasted picture.png";
        const TEXT: &str = "Pasted text.txt";
        let clipboard = Shared::of(cx).services.platform.clipboard.clone();
        let name = match clipboard.has_picture() {
            _ if into.local().is_none() => return,
            true => PICTURE,
            false if clipboard.has_text() => TEXT,
            false => return,
        };
        let read = move || {
            let (reply, content) = std::sync::mpsc::channel();
            clipboard.content(Box::new(move |content| _ = reply.send(content)));
            match content.recv().ok().transpose()?.flatten() {
                Some(Pasted::Picture(png)) => Ok((PICTURE.into(), png)),
                Some(Pasted::Text(text)) => Ok((TEXT.into(), text.into_bytes())),
                None => Err(Error::other("It isn't on the clipboard any more.")),
            }
        };
        self.make_file(into, &name.into(), read, window, cx);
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

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::error::Result;
    use bex_platform::{Changed, MemoryClipboard, Owner, Reply};
    use gpui::{AppContext as _, TestAppContext};
    use parking_lot::Mutex;

    /// Answers what was cut only when it is told to, as when another program is busy.
    #[derive(Default)]
    struct Slow {
        memory: MemoryClipboard,
        asked: Mutex<Vec<Reply<Option<FilesOnClipboard>>>>,
    }

    impl Clipboard for Slow {
        fn has_files(&self) -> bool {
            self.memory.has_files()
        }
        fn set_files(&self, owner: Owner, files: &FilesOnClipboard) -> Result<()> {
            self.memory.set_files(owner, files)
        }
        fn files(&self, _: Reply<Option<FilesOnClipboard>>) {
            panic!("nobody pastes");
        }
        fn cut_files(&self, reply: Reply<Option<FilesOnClipboard>>) {
            self.asked.lock().push(reply);
        }
        fn files_were_moved(&self, files: FilesOnClipboard, reply: Reply<()>) {
            self.memory.files_were_moved(files, reply);
        }
        fn take_back(&self, owner: Owner) -> Result<()> {
            self.memory.take_back(owner)
        }
        fn has_picture(&self) -> bool {
            self.memory.has_picture()
        }
        fn content(&self, _: Reply<Option<Pasted>>) {
            panic!("nobody pastes");
        }
        fn has_text(&self) -> bool {
            self.memory.has_text()
        }
        fn set_text(&self, owner: Owner, text: &str) -> Result<()> {
            self.memory.set_text(owner, text)
        }
        fn text(&self, reply: Reply<Option<String>>) {
            self.memory.text(reply);
        }
        fn on_change(&self, changed: Changed) -> Result<Registration> {
            self.memory.on_change(changed)
        }
    }

    #[gpui::test]
    fn paste_does_not_wait_for_a_busy_program(cx: &mut TestAppContext) {
        let clipboard = Arc::new(Slow::default());
        let shown = cx.new(|cx| OnClipboard::new(clipboard.clone(), cx));
        let state = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            shown.read_with(cx, |shown, _| (shown.has_files(), shown.has_cut()))
        };
        assert_eq!(state(cx), (false, false));

        let files = FilesOnClipboard {
            paths: vec![LocalPath::parse(r"C:\a").expect("a path")],
            intent: FileIntent::Cut,
        };
        clipboard.set_files(Owner::NONE, &files).expect("put");
        assert_eq!(state(cx), (true, false));
        clipboard.set_text(Owner::NONE, "text").expect("put");
        assert_eq!(state(cx), (false, false));

        // What was asked before the last change says nothing about it.
        let mut asked = std::mem::take(&mut *clipboard.asked.lock());
        let last = asked.pop().expect("asked again");
        for old in asked {
            old(Ok(Some(files.clone())));
        }
        assert_eq!(state(cx), (false, false));
        last(Ok(None));

        clipboard.set_files(Owner::NONE, &files).expect("put");
        assert_eq!(state(cx), (true, false));
        clipboard.asked.lock().pop().expect("asked")(Ok(Some(files)));
        assert_eq!(state(cx), (true, true));
    }
}
