//! Archives in the list. They are on the disk in memory and in a real folder of the same name, where they are extracted.

use std::{fs, path::Path};

use bex_archive::Resolution;
use bex_core::{Location, path::LocalPath};
use bex_ops::{Answer, Ask, Job, Outcome, Phase};
use bex_platform::{OpenAs, Secret};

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
        let file = local(&folder.join(name));
        // The list reads the disk in memory, and what reads an archive the real one.
        fs::write(folder.join(name), bytes).expect("the archive");
        let mut f = Self::new(cx, r"C:\work", |disk| {
            small(disk);
            disk.add_file(&file, bytes.to_vec());
        });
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
