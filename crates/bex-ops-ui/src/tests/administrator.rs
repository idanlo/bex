//! What only an administrator can do: one question and one prompt, however many files it is about.

use std::{
    ops::ControlFlow,
    os::unix::fs::PermissionsExt as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Instant,
};

use bex_core::{JobCtl, LocalPath, Result};
use bex_platform::{AdminTask, FastOps, Owner};

use super::*;

/// Windows, with somebody who says yes to every prompt.
struct Prompting {
    disk: Arc<dyn FastOps>,
    prompts: Arc<AtomicUsize>,
    is_server: bool,
}

fn set_mode(folder: &Path, mode: u32) {
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).expect("set the permissions");
}

impl FastOps for Prompting {
    fn is_on_server(&self, _: &LocalPath) -> bool {
        self.is_server
    }

    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        self.disk.rename(from, to, replace)
    }

    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        self.disk.copy(from, to, replace, job, progress)
    }

    fn as_administrator(&self, _: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
        self.prompts.fetch_add(1, Ordering::Relaxed);
        let copy = |task: &AdminTask| {
            let AdminTask::Copy {
                from, into, name, ..
            } = task
            else {
                panic!("only copies are tested");
            };
            let folder = into.to_path_buf();
            set_mode(&folder, 0o755);
            fs::copy(
                from.to_path_buf(),
                folder.join(name.as_ref().display().to_string()),
            )?;
            set_mode(&folder, 0o555);
            Ok(())
        };
        Ok(tasks.iter().map(copy).collect())
    }
}

const FILES: [&str; 3] = ["in/a.txt", "in/b.txt", "in/c.txt"];

/// Three files, and a folder that takes none.
fn locked(cx: &mut TestAppContext) -> (Fixture, Arc<AtomicUsize>) {
    locked_on(cx, false)
}

fn locked_on(cx: &mut TestAppContext, is_server: bool) -> (Fixture, Arc<AtomicUsize>) {
    let prompts = Arc::<AtomicUsize>::default();
    let fixture = Fixture::with(cx, |services| {
        services.fast_ops = Arc::new(Prompting {
            disk: services.fast_ops.clone(),
            prompts: prompts.clone(),
            is_server,
        });
    });
    for file in FILES {
        fixture.file(file, "x", 1);
    }
    fs::create_dir_all(fixture.path("locked")).expect("make a folder");
    set_mode(&fixture.path("locked"), 0o555);
    (fixture, prompts)
}

fn copied(fixture: &Fixture) -> usize {
    let there = FILES.map(|file| fixture.path(&file.replace("in/", "locked/")).exists());
    there.into_iter().filter(|there| *there).count()
}

#[gpui::test]
fn one_question_for_one_folder(cx: &mut TestAppContext) {
    let (mut fixture, prompts) = locked(cx);
    fixture.copy(&FILES, "locked");
    assert!(fixture.shown("dialog.problems"));
    assert!(fixture.shown("problems.row:0") && !fixture.shown("problems.row:1"));
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(copied(&fixture), 3);
    assert_eq!(prompts.load(Ordering::Relaxed), 1);
    assert!(!fixture.shown("dialog.problems"));
    assert_eq!(fixture.notice().as_deref(), Some("Copied 3 items"));
    set_mode(&fixture.path("locked"), 0o755);
}

/// No administrator of this PC can help on a server. "Try again" is for somebody who has got the permission meanwhile.
#[gpui::test]
fn a_server_is_not_asked_for_an_administrator(cx: &mut TestAppContext) {
    let (mut fixture, prompts) = locked_on(cx, true);
    fixture.copy(&FILES, "locked");
    assert!(fixture.shown("problems.row:0") && !fixture.shown("problems.row:1"));
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!((copied(&fixture), prompts.load(Ordering::Relaxed)), (0, 0));
    assert!(fixture.shown("dialog.problems"), "it is still refused");
    set_mode(&fixture.path("locked"), 0o755);
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!((copied(&fixture), prompts.load(Ordering::Relaxed)), (3, 0));
}

#[gpui::test]
fn skipping_is_for_all_of_them(cx: &mut TestAppContext) {
    let (mut fixture, prompts) = locked(cx);
    fixture.copy(&FILES, "locked");
    fixture.click("dialog.secondary");
    fixture.work();
    assert!(!fixture.shown("dialog.problems"));
    assert_eq!((copied(&fixture), prompts.load(Ordering::Relaxed)), (0, 0));
    assert_eq!(fixture.notice().as_deref(), Some("Skipped 3 items"));
    set_mode(&fixture.path("locked"), 0o755);
}

#[gpui::test]
fn other_problems_have_their_own_answers(cx: &mut TestAppContext) {
    let (mut fixture, prompts) = locked(cx);
    fixture.copy(
        &["in/a.txt", "in/b.txt", "in/c.txt", "in/gone.txt"],
        "locked",
    );
    assert!(fixture.shown("problems.row:3"));
    // Any of the three buttons is for all three.
    fixture.click("problems.row:1.administrator");
    // The engine doesn't wait for this: one file is still asked about, so while Windows prompts nobody is at work.
    let until = Instant::now() + Duration::from_secs(20);
    while copied(&fixture) < 3 && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    fixture.work();
    assert_eq!((copied(&fixture), prompts.load(Ordering::Relaxed)), (3, 1));
    assert!(fixture.shown("dialog.problems"), "one file is missing");
    fixture.click("dialog.primary");
    fixture.work();
    assert_eq!(
        fixture.notice().as_deref(),
        Some("Copied 3 items, skipped 1")
    );
    set_mode(&fixture.path("locked"), 0o755);
}
