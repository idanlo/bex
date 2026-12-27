//! Dragging files out of an archive, from a tab that is in one and from the list of one in the preview.
//!
//! Every program takes real files, so the files are extracted first, into a folder for temporary files, and the drag
//! starts when they are there. Until then the person holds the button. Whoever lets go of it wants nothing any more.
//!
//! The copies stay after the drag, because File Explorer answers a drop at once and copies in the background. They go
//! when Bex closes, and what a Bex that was ended has left goes at the next start.

use std::{
    fs::{self, File, Metadata},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, SystemTime},
};

use bex_archive::{ExtractOptions, Layout, Why};
use bex_core::{
    Location,
    entry::Time,
    error::{Error, ErrorKind, Result},
    job::JobCtl,
    path::LocalPath,
};
use bex_platform::{Drag, DragItem, DropEffects};
use bex_workbench::TabEvent;
use gpui::{
    AppContext as _, Context, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, SharedString,
    Styled as _, Subscription, Window, canvas,
};
use parking_lot::Mutex;

use crate::{
    commands::owner_of,
    extract::{Opens, forget_copies, set_read_only, unique},
    locked::is_locked,
    shared::Shared,
    tab::FilesTab,
    words,
};

/// The status bar says what the person waits for, if it takes longer than this.
const SAY_AFTER: Duration = Duration::from_millis(300);
/// The file that a running Bex keeps locked in its folder.
const LOCK: &str = "in use";

/// Files that are being extracted for a drag. Dropping this gives them up.
pub(crate) struct Fetching {
    ctl: Arc<JobCtl>,
    text: SharedString,
    /// It takes so long that the status bar says it.
    pub slow: bool,
    _esc: Subscription,
}

impl Fetching {
    /// What the status bar says.
    pub fn status(&self) -> Option<SharedString> {
        self.slow.then(|| self.text.clone())
    }
}

#[cfg(test)]
impl Fetching {
    /// Something that never gets ready.
    pub fn without_end(cx: &mut Context<FilesTab>) -> Self {
        Self {
            ctl: Arc::new(JobCtl::new()),
            text: SharedString::default(),
            slow: false,
            _esc: stop_on_esc(cx),
        }
    }
}

/// Whatever has the keyboard, which can be the preview.
fn stop_on_esc(cx: &mut Context<FilesTab>) -> Subscription {
    let this = cx.weak_entity();
    cx.intercept_keystrokes(move |event, _, cx| {
        if event.keystroke.key == "escape" {
            this.update(cx, |tab, cx| tab.stop_fetching(cx)).ok();
            cx.stop_propagation();
        }
    })
}

impl Drop for Fetching {
    fn drop(&mut self) {
        self.ctl.cancel(); // too late to matter once they are there
    }
}

/// The copies that were made for drags since Bex started. All but `new` blocks.
#[derive(Clone)]
pub(crate) struct Copies {
    /// Where every running Bex has a folder of its own, once something was dragged.
    base: PathBuf,
    run: Arc<Mutex<Option<Run>>>,
}

struct Run {
    folder: PathBuf,
    /// Tells another Bex that starts meanwhile to leave the folder alone. Windows takes the lock back however this one
    /// ends.
    lock: File,
    made: usize,
    kept: Vec<Kept>,
}

/// What was handed to a drag, as it was then.
struct Kept {
    folder: PathBuf,
    files: Vec<(PathBuf, SystemTime, u64)>,
}

impl Copies {
    pub fn new() -> Self {
        Self::in_folder(std::env::temp_dir().join("Bex").join("dragged"))
    }

    pub fn in_folder(base: PathBuf) -> Self {
        // In the form that an extraction names its files in, or `close` doesn't know them again.
        let same = LocalPath::from_path(&base).map(|base| base.to_path_buf());
        Self {
            base: same.unwrap_or(base),
            run: Arc::default(),
        }
    }

    /// An empty folder for one drag, so that every file can have its own name.
    fn folder(&self) -> Result<PathBuf> {
        let mut run = self.run.lock();
        let run = match &mut *run {
            Some(run) => run,
            none => {
                let folder = self.base.join(unique());
                fs::create_dir_all(&folder)?;
                let lock = File::create_new(folder.join(LOCK))?;
                if let Err(error) = lock.try_lock() {
                    log::debug!("another Bex could take our copies for leftovers: {error}");
                }
                none.insert(Run {
                    folder,
                    lock,
                    made: 0,
                    kept: Vec::new(),
                })
            }
        };
        run.made += 1;
        let folder = run.folder.join(run.made.to_string());
        fs::create_dir(&folder)?;
        Ok(folder)
    }

    /// Remembers what is dragged, to know at the end what somebody has changed since.
    fn keep(&self, folder: PathBuf, files: Vec<(PathBuf, SystemTime, u64)>) {
        if let Some(run) = &mut *self.run.lock() {
            run.kept.push(Kept { folder, files });
        }
    }

    /// Deletes copies that no program has heard of.
    fn discard(&self, folder: &Path) {
        if let Some(run) = &mut *self.run.lock() {
            run.kept.retain(|kept| kept.folder != folder);
        }
        if let Err(error) = fs::remove_dir_all(folder) {
            log::debug!("the copy for a drag stays until the next start: {error}");
        }
    }

    /// Whether anything was dragged. Quick.
    pub fn is_empty(&self) -> bool {
        // Held for longer only while a folder is made, and then there is something.
        self.run.try_lock().is_some_and(|run| run.is_none())
    }

    /// Bex closes: deletes the copies. One that a program is still reading stays for the next start, and one that
    /// somebody has worked in stays for good: a program that was dropped a file on saves it here.
    pub fn close(&self) {
        let Some(run) = self.run.lock().take() else {
            return;
        };
        for Kept { folder, files } in &run.kept {
            if files.iter().any(|(path, ..)| is_open(path)) {
                continue;
            }
            forget_copies(folder, &|path, about| {
                files.iter().any(|(ours, modified, size)| {
                    ours == path
                        && about.len() == *size
                        && about.modified().is_ok_and(|at| at == *modified)
                })
            });
        }
        drop(run.lock);
        remove_run(&run.folder);
    }

    /// Deletes what a Bex has left that was ended by force, or whose copies were still being read.
    pub fn forget_left(&self) {
        let Ok(runs) = fs::read_dir(&self.base) else {
            return; // there never was one
        };
        for run in runs.flatten() {
            let folder = run.path();
            // Without the file, that Bex had got as far as deleting it.
            if File::open(folder.join(LOCK)).is_ok_and(|lock| lock.try_lock().is_err()) {
                continue;
            }
            for drag in fs::read_dir(&folder).into_iter().flatten().flatten() {
                let Ok(about) = drag.metadata() else { continue };
                if let (true, Ok(made)) = (about.is_dir(), about.created()) {
                    // A copy has the date of its original. When in doubt it stays.
                    let untouched = |_: &Path, about: &Metadata| {
                        about.modified().is_ok_and(|modified| modified <= made)
                    };
                    forget_copies(&drag.path(), &untouched);
                }
            }
            remove_run(&folder);
        }
    }
}

/// Removes the folder of one Bex, unless there is still a copy in it.
fn remove_run(folder: &Path) {
    fs::remove_file(folder.join(LOCK)).ok();
    fs::remove_dir(folder).ok();
}

/// Whether a program has a file open: File Explorer may still be copying it.
#[cfg(windows)]
fn is_open(file: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt as _;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let alone = File::options().read(true).share_mode(0).open(file);
    alone.is_err_and(|error| error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

#[cfg(not(windows))]
fn is_open(_: &Path) -> bool {
    false
}

/// Files that are ready to be dragged.
struct Ready {
    folder: PathBuf,
    items: Vec<DragItem>,
}

/// What the extraction of files for a drag needs.
struct Wanted {
    archive: Location,
    only: Vec<Arc<str>>,
    copies: Copies,
    ctl: Arc<JobCtl>,
}

impl Wanted {
    /// Extracts the files. All of them, or none: nobody would notice that one is missing. Blocks. An error comes with the
    /// place of the file it is about, if it is about one.
    fn fetch(
        &self,
        archives: &bex_archive::Archives,
        backends: &bex_core::Backends,
    ) -> Result<Ready, (Error, Option<Location>)> {
        let folder = self.copies.folder().map_err(|error| (error, None))?;
        let fetched = self.fetch_into(&folder, archives, backends);
        match fetched {
            Ok(items) => Ok(Ready { folder, items }),
            Err(error) => {
                self.copies.discard(&folder);
                Err(error)
            }
        }
    }

    fn fetch_into(
        &self,
        folder: &Path,
        archives: &bex_archive::Archives,
        backends: &bex_core::Backends,
    ) -> Result<Vec<DragItem>, (Error, Option<Location>)> {
        let place = LocalPath::from_path(folder).ok_or_else(|| {
            let error = Error::other("There is no folder for temporary files");
            (error, None)
        })?;
        let options = ExtractOptions {
            layout: Layout::Here,
            only: self.only.clone(),
            ..ExtractOptions::default()
        };
        let answers = Opens::default();
        let done = archives
            .extract(
                backends,
                &self.archive,
                &place,
                &options,
                &answers,
                &self.ctl,
            )
            .map_err(|error| match answers.locked.load(Relaxed) {
                true => (ErrorKind::Auth.into(), None),
                false => (error, None),
            })?;
        if let Some(problem) = done.problems.into_iter().next() {
            let at = Location::Archive {
                file: self.archive.clone().into(),
                inner: problem.path.into(),
            };
            let error = match problem.why {
                Why::Failed(error) => error,
                Why::Outside | Why::Link => Error::other("It is a link"),
            };
            return Err((error, Some(at)));
        }
        let (mut items, mut files) = (Vec::new(), Vec::new());
        for made in done.created {
            let path = made.to_path_buf();
            let about = fs::metadata(&path).and_then(|about| {
                // Where it is dropped it is a file like any other.
                if about.permissions().readonly() {
                    set_read_only(&path, false)?;
                }
                Ok((about.len(), about.modified()?))
            });
            let (size, modified) = about.map_err(|error| (error.into(), None))?;
            files.push((path, modified, size));
            items.push(DragItem {
                path: made,
                is_folder: false,
                size,
                modified: Time::from(modified),
            });
        }
        if items.is_empty() {
            return Err((ErrorKind::NotFound.into(), None));
        }
        self.copies.keep(folder.to_path_buf(), files);
        Ok(items)
    }
}

impl FilesTab {
    /// Drags files that are in one archive, as soon as they are extracted. The left button is down.
    pub fn drag_from_archive(
        &mut self,
        files: Vec<Location>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = files.first().cloned() else {
            return;
        };
        let text = words::getting_ready(&first.title(), files.len());
        let mut archive = None;
        let mut only = Vec::new();
        for file in files {
            if let Location::Archive { file, inner } = file {
                archive.get_or_insert(file);
                only.push(inner);
            }
        }
        let Some(archive) = archive else {
            return;
        };
        let services = Shared::of(cx).services.clone();
        let copies = Shared::of(cx).copies.clone();
        let ctl = Arc::new(JobCtl::new());
        let wanted = Wanted {
            archive: (*archive).clone(),
            only,
            copies: copies.clone(),
            ctl: ctl.clone(),
        };
        let fetched = cx.background_spawn(async move {
            // Dropped with it, so that nobody waits for a drag that was given up before it began.
            wanted.ctl.checkpoint().map_err(|error| (error, None))?;
            wanted.fetch(&services.archives, &services.backends)
        });
        self.fetching = Some(Fetching {
            ctl: ctl.clone(),
            text,
            slow: false,
            _esc: stop_on_esc(cx),
        });
        cx.notify(); // the button is followed from the next frame on
        let same = ctl.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAY_AFTER).await;
            this.update(cx, |tab, cx| {
                if tab.is_fetching(&same)
                    && let Some(fetching) = &mut tab.fetching
                {
                    fetching.slow = true;
                    cx.emit(TabEvent::Status);
                }
            })
            .ok();
        })
        .detach();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let fetched = fetched.await;
            let unused = fetched.as_ref().ok().map(|ready| ready.folder.clone());
            let started = handle.update(cx, |_, window, cx| {
                this.update(cx, |tab, cx| {
                    // Another drag has begun, or the button came up.
                    if !tab.is_fetching(&ctl) {
                        return false;
                    }
                    tab.stop_fetching(cx);
                    match fetched {
                        Ok(ready) => return tab.drag_ready(ready, window, cx),
                        // A drag can't go on after a dialog. The next one works.
                        Err((error, _)) if is_locked(&first, &error) => {
                            tab.ask_password(Some((first, None)), false, window, cx);
                        }
                        Err((error, at)) => {
                            tab.could_not("drag", &at.unwrap_or(first), &error, window, cx);
                        }
                    }
                    false
                })
            });
            if !matches!(started, Ok(Ok(true)))
                && let Some(folder) = unused
            {
                cx.background_spawn(async move { copies.discard(&folder) })
                    .detach();
            }
        })
        .detach();
    }

    fn is_fetching(&self, ctl: &Arc<JobCtl>) -> bool {
        let fetching = self.fetching.as_ref();
        fetching.is_some_and(|fetching| Arc::ptr_eq(&fetching.ctl, ctl))
    }

    /// Nobody waits for files to drag any more.
    pub(crate) fn stop_fetching(&mut self, cx: &mut Context<Self>) {
        if self.fetching.take().is_some() {
            cx.emit(TabEvent::Status);
            cx.notify();
        }
    }

    /// Hands the copies to Windows. False if it doesn't take them.
    fn drag_ready(&self, ready: Ready, window: &Window, cx: &Context<Self>) -> bool {
        let Ready { folder, items } = ready;
        let drag = Drag {
            items,
            // Never a move: the copy is ours to delete, and nothing goes out of the archive.
            allowed: DropEffects::COPY,
            image: None,
            right_button: false,
        };
        let copies = Shared::of(cx).copies.clone();
        let background = cx.background_executor().clone();
        let done = Box::new(move |result: Result<DropEffects>| match result {
            // The button came up at the last moment, and nobody has seen the files.
            Err(error) if error.is_cancelled() => {
                let discard = async move { copies.discard(&folder) };
                background.spawn(discard).detach();
            }
            Err(error) => log::warn!("the drag did not work: {error}"),
            // They stay, also when the answer is that nothing was taken: not every program tells the truth.
            Ok(_) => {}
        });
        let service = Shared::of(cx).services.platform.drag_drop.clone();
        let started = service.start_drag(owner_of(window), drag, done);
        if let Err(error) = &started {
            log::warn!("cannot drag files from an archive: {error}");
        }
        started.is_ok()
    }

    /// Notices that the button comes up, wherever the pointer is.
    pub(crate) fn follow_fetching(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        self.fetching.as_ref()?;
        let tab = cx.weak_entity();
        let follow = move |_, (), window: &mut Window, _: &mut gpui::App| {
            let up = tab.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase.capture() && event.button == MouseButton::Left {
                    up.update(cx, |tab, cx| tab.stop_fetching(cx)).ok();
                }
            });
            let moved = tab.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                // It came up where nobody told us.
                if phase.capture() && event.pressed_button != Some(MouseButton::Left) {
                    moved.update(cx, |tab, cx| tab.stop_fetching(cx)).ok();
                }
            });
        };
        Some(canvas(|_, _, _| {}, follow).absolute().size_0())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long_ago() -> SystemTime {
        SystemTime::now() - Duration::from_secs(100_000)
    }

    /// A copy with a date, as an extraction leaves it.
    fn copy(copies: &Copies, name: &str, modified: SystemTime) -> (PathBuf, PathBuf) {
        let folder = copies.folder().expect("a folder");
        let file = folder.join(name);
        fs::write(&file, name).expect("a file");
        let open = File::options().write(true).open(&file).expect("the file");
        open.set_modified(modified).expect("a date");
        (folder, file)
    }

    fn kept(copies: &Copies, name: &str, modified: SystemTime) -> PathBuf {
        let (folder, file) = copy(copies, name, modified);
        let about = fs::metadata(&file).expect("the file");
        let files = vec![(file.clone(), about.modified().expect("a date"), about.len())];
        copies.keep(folder, files);
        file
    }

    #[test]
    fn copies_go_when_bex_closes_and_work_in_them_stays() {
        let base = tempfile::tempdir().expect("a folder");
        let copies = Copies::in_folder(base.path().join("dragged"));
        assert!(copies.is_empty());
        copies.close();
        assert!(!base.path().join("dragged").exists(), "nothing was dragged");

        let old = kept(&copies, "a.txt", long_ago());
        // From a PC in another time zone, or without a date.
        let ahead = kept(
            &copies,
            "a.txt",
            SystemTime::now() + Duration::from_secs(9000),
        );
        let worked_in = kept(&copies, "b.txt", long_ago());
        fs::write(&worked_in, "an hour of work").expect("it can be changed");
        assert!(!copies.is_empty());
        copies.close();
        assert!(!old.exists() && !ahead.exists() && worked_in.exists());

        fs::remove_file(&worked_in).expect("ours");
        copies.forget_left();
        let left = fs::read_dir(base.path().join("dragged")).expect("the folder");
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_start_takes_only_what_an_ended_bex_has_left() {
        let base = tempfile::tempdir().expect("a folder");
        let ended = Copies::in_folder(base.path().to_path_buf());
        let running = Copies::in_folder(base.path().to_path_buf());
        let left = kept(&ended, "a.txt", long_ago());
        let used = kept(&running, "a.txt", long_ago());
        std::thread::sleep(Duration::from_millis(20));
        let changed = kept(&ended, "b.txt", SystemTime::now() + Duration::from_secs(60));
        ended.run.lock().take(); // with its lock, as when Windows ends it
        running.forget_left();
        assert!(!left.exists() && used.exists() && changed.exists());
    }

    #[test]
    fn a_copy_that_nobody_has_seen_goes_at_once() {
        let base = tempfile::tempdir().expect("a folder");
        let copies = Copies::in_folder(base.path().to_path_buf());
        let file = kept(&copies, "a.txt", long_ago());
        copies.discard(file.parent().expect("a folder"));
        assert!(!file.exists());
        assert!(copies.run.lock().as_ref().expect("a run").kept.is_empty());
    }
}
