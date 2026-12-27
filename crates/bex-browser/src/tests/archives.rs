//! Archives in the list. They are on the disk in memory and in a real folder of the same name, where they are extracted.

use std::{fs, path::Path};

use bex_archive::Resolution;
use bex_core::{Location, path::LocalPath};
use bex_ops::{Answer, Ask, Job, Outcome, Phase};
use bex_platform::{
    Drag, DragDone, DragDrop, DropEffects, DropHandler, OpenAs, Owner, Registration, Secret,
};
use parking_lot::Mutex;

use super::*;
use crate::{
    extract::{Into, folder_on_disk, resolution},
    messages::{Answer as Button, message},
};

/// `summary.csv` and `readme.txt`, both of November 2026.
const NOVEMBER: &[u8] = include_bytes!("archives/november.zip");
/// The same with the password "bex".
const LOCKED: &[u8] = include_bytes!("archives/locked.zip");

fn local(path: &Path) -> Location {
    Location::Local(LocalPath::from_path(path).expect("a path"))
}

impl Fixture {
    /// A tab in a real folder with this archive.
    fn with_archive(cx: &mut TestAppContext, folder: &Path, name: &str, bytes: &[u8]) -> Self {
        Self::with_archive_and(cx, folder, name, bytes, Services::fallback())
    }

    fn with_archive_and(
        cx: &mut TestAppContext,
        folder: &Path,
        name: &str,
        bytes: &[u8],
        platform: Services,
    ) -> Self {
        let file = local(&folder.join(name));
        // The list reads the disk in memory, and what reads an archive the real one.
        fs::write(folder.join(name), bytes).expect("the archive");
        let disk = MemBackend::new();
        small(&disk);
        disk.add_file(&file, bytes.to_vec());
        let mut f = Self::on(cx, r"C:\work", disk, platform, false);
        f.go(local(folder));
        f
    }

    fn go(&mut self, to: Location) {
        self.tab
            .update(&mut self.cx, |tab, cx| tab.go(to, None, cx));
        self.loaded();
    }

    fn act(
        &mut self,
        act: impl FnOnce(&mut FilesTab, &mut gpui::Window, &mut gpui::Context<FilesTab>),
    ) {
        let tab = self.tab.clone();
        self.cx
            .update(|window, cx| tab.update(cx, |tab, cx| act(tab, window, cx)));
        self.settle();
    }

    fn last_job(&mut self) -> Job {
        let engine = self
            .cx
            .update(|_, cx| crate::shared::Shared::of(cx).services.ops.clone());
        engine.jobs().into_iter().next().expect("a job")
    }

    fn ends(&mut self, job: &Job) -> Outcome {
        let phase = job.wait_for(Duration::from_secs(20));
        assert_eq!(phase, Phase::Finished, "{:?}", job.questions());
        self.settle();
        let outcome = job.outcome().expect("it is over");
        assert!(outcome.problems.is_empty(), "{:?}", outcome.problems);
        outcome
    }

    fn says(&mut self) -> Option<crate::messages::Message> {
        self.tab.read_with(&self.cx, |tab, cx| {
            let listing = tab.listing.as_ref().expect("a folder");
            message(listing, tab.slow, None, cx)
        })
    }

    fn is_shown(&mut self, id: &'static str) -> bool {
        self.settle();
        self.cx.debug_bounds(id).is_some()
    }
}

#[test]
fn only_replace_replaces() {
    assert_eq!(resolution(&Answer::Replace), Resolution::Replace);
    assert_eq!(resolution(&Answer::KeepBoth), Resolution::KeepBoth);
    for other in [Answer::Skip, Answer::TryAgain, Answer::ReplaceOlder] {
        assert_eq!(resolution(&other), Resolution::Skip);
    }
}

#[test]
fn an_archive_in_an_archive_starts_beside_the_outer_one() {
    let folder = |text: &str| folder_on_disk(&at(text)).map(Location::Local);
    assert_eq!(folder(r"C:\work\a.zip"), Some(at(r"C:\work")));
    assert_eq!(folder(r"C:\work\a.zip\in\b.7z\c"), Some(at(r"C:\work")));
    assert_eq!(folder("s3://a/b.zip"), None);
}

/// The menu says which folder there will be.
#[gpui::test]
fn the_menu_names_the_folder_that_is_made(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "t70.tar.gz", NOVEMBER);
    f.click(0, Modifiers::none());
    let workbench = f.workbench.clone();
    let name = f.cx.update(|window, cx| {
        let scope = workbench.read(cx).command_scope(window, cx);
        crate::commands::extract_name(&scope, cx)
    });
    assert_eq!(name, "Extract to “t70\\”");
    f.act(|tab, window, cx| tab.extract(Into::Folder, window, cx));
    let job = f.last_job();
    assert_eq!(f.ends(&job).items, 2);
    assert!(real.path().join("t70").join("summary.csv").exists());
}

/// Somebody has worked on an extracted file, and extracts again.
#[gpui::test]
fn work_in_an_extracted_file_is_not_replaced(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "november.zip", NOVEMBER);
    let mine = real.path().join("november").join("summary.csv");
    let extract = |f: &mut Fixture| {
        f.click(0, Modifiers::none());
        f.act(|tab, window, cx| tab.extract(Into::Folder, window, cx));
        f.last_job()
    };
    let job = extract(&mut f);
    assert_eq!(f.ends(&job).items, 2);
    fs::write(&mine, "an hour of work").expect("the file can be changed");

    let job = extract(&mut f);
    assert_eq!(job.wait_for(Duration::from_secs(20)), Phase::NeedsAnswer);
    let questions = job.questions();
    assert_eq!(questions.len(), 2, "one for each file");
    for question in &questions {
        let Ask::Conflict(conflict) = &question.ask else {
            panic!("another question: {question:?}");
        };
        // The dates are in it, for "newer" and "older", and what the dialog starts with replaces nothing.
        assert!(conflict.old.modified.is_known() && conflict.new.modified.is_known());
        assert_eq!(conflict.suggested(), Answer::Skip, "{conflict:?}");
        assert!(job.answer(question.id, conflict.suggested()));
    }
    let outcome = f.ends(&job);
    assert_eq!((outcome.items, outcome.skipped), (0, 2));
    assert_eq!(fs::read_to_string(&mine).expect("there"), "an hour of work");

    let job = extract(&mut f);
    assert_eq!(job.wait_for(Duration::from_secs(20)), Phase::NeedsAnswer);
    job.answer_conflicts(bex_ops::OnConflict::KeepBoth);
    assert_eq!(f.ends(&job).items, 2);
    assert_eq!(fs::read_to_string(&mine).expect("there"), "an hour of work");
    assert!(mine.with_file_name("summary (2).csv").exists());
}

/// Somebody replaces the archive that a tab is in, while another tab is in front.
#[gpui::test]
fn a_replaced_archive_is_read_again_when_its_tab_comes_back(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "november.zip", NOVEMBER);
    let file = local(&real.path().join("november.zip"));
    f.go(file.enter_archive());
    assert_eq!(f.names(), ["readme.txt", "summary.csv"]);
    let other = include_bytes!("archives/other.zip");
    let switch = |f: &mut Fixture, active| {
        f.act(|tab, window, cx| tab.set_active(active, window, cx));
    };
    switch(&mut f, false);
    fs::write(real.path().join("november.zip"), other).expect("the other archive");
    f.disk.add_file(&file, other.to_vec());
    switch(&mut f, true);
    f.until("the new list is there", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.snapshot.len() == 1)
    });
    assert_eq!(f.names(), ["december.txt"]);
}

#[gpui::test]
fn files_are_copied_out_of_an_archive(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "november.zip", NOVEMBER);
    f.go(local(&real.path().join("november.zip")).enter_archive());
    assert_eq!(f.names(), ["readme.txt", "summary.csv"]);
    f.click(1, Modifiers::none());
    f.keys("ctrl-c");
    f.go(local(real.path()));
    f.keys("ctrl-v");
    let job = f.last_job();
    assert_eq!(f.ends(&job).items, 1);
    let copy = fs::read_to_string(real.path().join("summary.csv")).expect("it is there");
    assert!(copy.starts_with("date,total"), "{copy}");
    assert!(
        !real.path().join("readme.txt").exists(),
        "only what was selected"
    );
}

#[gpui::test]
fn a_protected_archive_asks_when_it_is_opened(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "locked.zip", LOCKED);
    let file = local(&real.path().join("locked.zip"));
    f.go(file.enter_archive());
    assert!(f.is_shown("dialog.password"));
    f.keys("n o enter");
    f.until("it was tried", |tab| tab.asked_password.is_some());
    for _ in 0..500 {
        if f.is_shown("dialog.password") {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(f.is_shown("dialog.password"), "it asks again");
    f.keys("b e x enter");
    let archives =
        f.cx.update(|_, cx| crate::shared::Shared::of(cx).services.archives.clone());
    for _ in 0..500 {
        if !archives.is_locked(&file) {
            break;
        }
        f.settle();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!archives.is_locked(&file));
    f.loaded();
    assert!(!f.is_shown("dialog.password"));
    assert_eq!(f.names(), ["readme.txt", "summary.csv"]);
}

#[gpui::test]
fn who_cancels_is_asked_again_when_a_file_opens(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "locked.zip", LOCKED);
    f.go(local(&real.path().join("locked.zip")).enter_archive());
    assert!(f.is_shown("dialog.password"));
    f.keys("escape");
    assert!(!f.is_shown("dialog.password"));
    assert_eq!(
        f.names(),
        ["readme.txt", "summary.csv"],
        "names are no secret here"
    );
    let inside = local(&real.path().join("locked.zip"))
        .enter_archive()
        .child("readme.txt", Kind::File)
        .expect("a file");
    f.act(|tab, window, cx| tab.open_file(inside, OpenAs::Default, window, cx));
    for _ in 0..500 {
        if f.is_shown("dialog.password") {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("nobody asks");
}

/// The drive has nothing to do with it, and Windows was not asked.
#[gpui::test]
fn a_file_that_is_no_archive_is_called_that(cx: &mut TestAppContext) {
    let cut = &NOVEMBER[..NOVEMBER.len() / 2];
    for bytes in [&b""[..], b"only some text", cut] {
        let real = tempfile::tempdir().expect("a folder");
        let mut f = Fixture::with_archive(cx, real.path(), "x.zip", bytes);
        f.go(local(&real.path().join("x.zip")).enter_archive());
        let said = f.says().expect("it can't be opened");
        assert_eq!(said.text, "“x.zip” is damaged or is not an archive.");
    }
}

/// An archive that hides even the names has nothing to show until then.
#[gpui::test]
fn a_locked_list_says_what_it_needs(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.add_file(&at(r"C:\work\locked.7z"), vec![0; 10]);
    });
    let place = at(r"C:\work\locked.7z").enter_archive();
    let locked = bex_core::error::Error::from(ErrorKind::Auth).at(&place);
    assert!(crate::locked::is_locked(&place, &locked));
    // What a server says about its own passwords is something else.
    let server = bex_core::error::Error::from_windows(1326).at(&place);
    assert!(!crate::locked::is_locked(&place, &server));
    assert!(!crate::locked::is_locked(&at(r"C:\work"), &locked));
    let said = f.cx.update(|_, cx| {
        let places = crate::shared::Shared::of(cx).places.read(cx);
        crate::messages::failed(&place, &locked, places)
    });
    assert_eq!(said.text, "“locked.7z” is protected.");
    assert_eq!(said.answers, [Button::EnterPassword]);
    assert!(f.says().is_none());
    let _ = Secret::new("");
}

/// Windows, as far as dragging goes: every drag ends as `released` says, and is written down.
#[derive(Default)]
struct Drags {
    seen: Mutex<Vec<Drag>>,
    /// The button is up already.
    released: bool,
}

impl DragDrop for Drags {
    fn accept_drops(&self, _: Owner, _: DropHandler) -> bex_core::error::Result<Registration> {
        Err(ErrorKind::Unsupported.into())
    }

    fn start_drag(&self, _: Owner, drag: Drag, done: DragDone) -> bex_core::error::Result<()> {
        self.seen.lock().push(drag);
        done(match self.released {
            true => Err(bex_core::Error::cancelled()),
            false => Ok(DropEffects::COPY),
        });
        Ok(())
    }

    fn drag(&self, _: Owner, _: &Drag) -> bex_core::error::Result<DropEffects> {
        unreachable!("it would hold up the main thread")
    }
}

/// A tab inside an archive, whose copies go to a folder of the test.
fn inside(
    cx: &mut TestAppContext,
    folder: &Path,
    name: &str,
    bytes: &[u8],
    drags: &Arc<Drags>,
) -> Fixture {
    let mut platform = Services::fallback();
    platform.drag_drop = drags.clone();
    let mut f = Fixture::with_archive_and(cx, folder, name, bytes, platform);
    let copies = crate::drag_out::Copies::in_folder(folder.join("dragged"));
    f.cx.update(|_, cx| cx.global_mut::<crate::shared::Shared>().copies = copies);
    f.go(local(&folder.join(name)).enter_archive());
    f
}

impl Fixture {
    /// Presses a row and moves away from it. The button stays down.
    fn pull(&mut self, row: usize) -> Point<Pixels> {
        let at = self.row(row);
        let none = Modifiers::none();
        self.cx.simulate_mouse_down(at, MouseButton::Left, none);
        self.settle();
        let to = at + point(px(9.), px(3.));
        self.cx.simulate_mouse_move(to, MouseButton::Left, none);
        to
    }

    fn fetched(&mut self) {
        self.until("the files are there", |tab| tab.fetching.is_none());
    }

    /// Everything in the folders of the drags, once the threads are done.
    fn copies(&mut self, folder: &Path) -> usize {
        self.settle();
        let runs = fs::read_dir(folder.join("dragged")).into_iter().flatten();
        let all = runs.flatten().flat_map(|run| fs::read_dir(run.path()));
        let is_drag = |entry: &fs::DirEntry| entry.path().is_dir();
        all.flatten().flatten().filter(is_drag).count()
    }
}

#[gpui::test]
fn selected_files_are_dragged_out_of_an_archive(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let drags = Arc::new(Drags::default());
    let mut f = inside(cx, real.path(), "november.zip", NOVEMBER, &drags);
    assert_eq!(f.names(), ["readme.txt", "summary.csv"]);
    let to = f.pull(1);
    f.fetched();
    let up = Modifiers::none();
    f.cx.simulate_mouse_up(to, MouseButton::Left, up);
    f.click(0, Modifiers::none());
    f.keys("ctrl-a");
    f.pull(0);
    f.fetched();
    let seen = std::mem::take(&mut *drags.seen.lock());
    let names = |drag: &Drag| -> Vec<String> {
        let paths = drag.items.iter().map(|item| &item.path);
        paths
            .map(|path| path.name_or_root().display().into_owned())
            .collect()
    };
    assert_eq!(seen.len(), 2);
    assert_eq!(names(&seen[0]), ["summary.csv"], "only this one");
    assert_eq!(names(&seen[1]), ["readme.txt", "summary.csv"]);
    for drag in &seen {
        assert_eq!(drag.allowed, DropEffects::COPY, "nobody takes them away");
        for item in &drag.items {
            let about = fs::metadata(item.path.to_path_buf()).expect("it is still there");
            assert!(!about.permissions().readonly() && about.len() == item.size);
            let modified = bex_core::Time::from(about.modified().expect("a date"));
            assert_eq!(modified, item.modified);
        }
    }
    assert_eq!(f.copies(real.path()), 2);
    let copies =
        f.cx.update(|_, cx| crate::shared::Shared::of(cx).copies.clone());
    copies.close();
    let left = fs::read_dir(real.path().join("dragged")).expect("the folder");
    assert_eq!(left.count(), 0);
}

#[gpui::test]
fn letting_go_early_leaves_nothing(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let drags = Arc::new(Drags::default());
    let mut f = inside(cx, real.path(), "november.zip", NOVEMBER, &drags);
    f.click(1, Modifiers::none());
    let at = f.row(1);
    let none = Modifiers::none();
    f.cx.simulate_mouse_down(at, MouseButton::Left, none);
    f.settle();
    // The button comes up before a thread has had the time to do anything.
    f.cx.update(|window, cx| {
        let position = at + point(px(9.), px(3.));
        let moved = gpui::MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: none,
        };
        window.dispatch_event(gpui::PlatformInput::MouseMove(moved), cx);
        let up = gpui::MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: none,
            click_count: 1,
        };
        window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
    });
    f.settle();
    assert!(f.tab.read_with(&f.cx, |tab, _| tab.fetching.is_none()));
    assert_eq!((drags.seen.lock().len(), f.copies(real.path())), (0, 0));
    assert_eq!(f.selected(), ["summary.csv"]);
    assert!(f.tab.read_with(&f.cx, |tab, _| tab.renaming.is_none()));

    // It came up while Windows was being told.
    let drags = Arc::new(Drags {
        released: true,
        ..Drags::default()
    });
    let mut f = inside(cx, real.path(), "november.zip", NOVEMBER, &drags);
    f.pull(1);
    f.fetched();
    assert_eq!((drags.seen.lock().len(), f.copies(real.path())), (1, 0));
}

/// While it takes long: the button comes up beside the list, or outside of the window without a word, or Esc.
#[gpui::test]
fn a_slow_drag_is_given_up_wherever_the_pointer_is(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let none = Modifiers::none();
    let beside = point(px(1190.), px(790.));
    for way in 0..3 {
        f.tab.update(&mut f.cx, |tab, cx| {
            tab.fetching = Some(crate::drag_out::Fetching::without_end(cx));
            cx.notify();
        });
        f.settle();
        let left = MouseButton::Left;
        f.cx.simulate_mouse_move(beside, left, none);
        assert!(f.tab.read_with(&f.cx, |tab, _| tab.fetching.is_some()));
        match way {
            0 => f.cx.simulate_mouse_up(beside, left, none),
            1 => f.cx.simulate_mouse_move(beside, None, none),
            _ => f.keys("escape"),
        }
        let is_over = f.tab.read_with(&f.cx, |tab, _| tab.fetching.is_none());
        assert!(is_over, "{way}");
    }
}

#[gpui::test]
fn the_status_bar_says_what_a_slow_drag_waits_for(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let mut f = Fixture::with_archive(cx, real.path(), "november.zip", NOVEMBER);
    f.act(|tab, window, cx| {
        let file = |name: &str| at(r"C:\none.zip").enter_archive().child(name, Kind::File);
        tab.drag_from_archive(file("a.txt").into_iter().collect(), window, cx);
        // As if it took long.
        let fetching = tab.fetching.as_mut().expect("a drag");
        assert_eq!(fetching.status(), None);
        fetching.slow = true;
        let said = tab.status(cx).pop().expect("it says so");
        assert_eq!(said.text, "Getting “a.txt” ready to drag\u{2026}");
        tab.stop_fetching(cx);
        assert!(tab.status(cx).iter().all(|text| text.id != "drag"));
    });
    assert_eq!(
        crate::words::getting_ready("a", 1200),
        "Getting 1,200 items ready to drag\u{2026}"
    );
}

#[gpui::test]
fn a_protected_archive_asks_and_the_next_drag_works(cx: &mut TestAppContext) {
    let real = tempfile::tempdir().expect("a folder");
    let drags = Arc::new(Drags::default());
    let mut f = inside(cx, real.path(), "locked.zip", LOCKED, &drags);
    f.keys("escape");
    f.pull(0);
    f.fetched();
    assert!(f.is_shown("dialog.password"));
    assert_eq!((drags.seen.lock().len(), f.copies(real.path())), (0, 0));
    f.keys("b e x enter");
    let file = local(&real.path().join("locked.zip"));
    let archives =
        f.cx.update(|_, cx| crate::shared::Shared::of(cx).services.archives.clone());
    for _ in 0..500 {
        f.settle();
        if !archives.is_locked(&file) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    f.loaded();
    f.pull(0);
    f.fetched();
    assert_eq!(drags.seen.lock().len(), 1);
}
