//! A program that has a file open is asked to close.

use std::{
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

use bex_core::{ErrorKind, LocalPath, Result, job::JobCtl};
use bex_platform::{FastOps, Program};
use gpui::TestAppContext;

use super::Fixture;

/// A disk whose files are held by a program until it closes.
struct Holding {
    disk: Arc<dyn FastOps>,
    has_closed: Arc<AtomicBool>,
    asked: Arc<AtomicUsize>,
}

impl FastOps for Holding {
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        match self.has_closed.load(Relaxed) {
            true => self.disk.rename(from, to, replace),
            false => Err(ErrorKind::InUse.into()),
        }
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

    fn used_by(&self, path: &LocalPath) -> Vec<Program> {
        vec![Program {
            name: "PowerPoint".into(),
            id: 7,
            can_close: true,
            holds: path.clone(),
        }]
    }

    fn still_uses(&self, _: &Program) -> bool {
        !self.has_closed.load(Relaxed)
    }

    fn close_programs(&self, _: &[Program], goes_on: &dyn Fn() -> bool) -> bool {
        self.asked.fetch_add(1, Relaxed);
        while goes_on() && !self.has_closed.load(Relaxed) {
            thread::sleep(Duration::from_millis(5));
        }
        self.has_closed.load(Relaxed)
    }
}

fn held(cx: &mut TestAppContext) -> (Fixture, Arc<AtomicBool>, Arc<AtomicUsize>) {
    let (has_closed, asked) = (Arc::<AtomicBool>::default(), Arc::<AtomicUsize>::default());
    let fixture = Fixture::with(cx, |services| {
        services.fast_ops = Arc::new(Holding {
            disk: services.fast_ops.clone(),
            has_closed: has_closed.clone(),
            asked: asked.clone(),
        });
    });
    std::fs::create_dir_all(fixture.path("out")).expect("make a folder");
    (fixture, has_closed, asked)
}

/// The question goes by itself, a moment after the program.
fn goes_on(fixture: &mut Fixture) {
    for _ in 0..500 {
        fixture.refresh();
        if !fixture.shown("dialog.problems") {
            return fixture.work();
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the question stays");
}

#[gpui::test]
fn closing_the_program_does_the_rest(cx: &mut TestAppContext) {
    let (mut fixture, has_closed, asked) = held(cx);
    fixture.file("in/plan.pptx", "x", 1);
    fixture.move_to(&["in/plan.pptx"], "out");
    fixture.notice_it();
    fixture.click("dialog.closeprogram");
    fixture.refresh();
    assert!(fixture.shown("dialog.problems"), "it waits");
    fixture.click("dialog.closeprogram"); // grey now
    has_closed.store(true, Relaxed);
    goes_on(&mut fixture);
    assert_eq!(asked.load(Relaxed), 1);
    assert!(!fixture.shown("dialog.problems"));
    assert!(fixture.path("out/plan.pptx").exists());
}

#[gpui::test]
fn one_press_is_for_all_files_of_a_program(cx: &mut TestAppContext) {
    let (mut fixture, has_closed, asked) = held(cx);
    let files = ["in/a.pptx", "in/b.pptx"];
    for file in files {
        fixture.file(file, "x", 1);
    }
    fixture.move_to(&files, "out");
    fixture.notice_it();
    assert!(!fixture.shown("dialog.closeprogram"), "it is in the rows");
    fixture.click("problems.row:1.closeprogram");
    has_closed.store(true, Relaxed);
    goes_on(&mut fixture);
    assert_eq!(asked.load(Relaxed), 1);
    assert!(!fixture.shown("dialog.problems"));
    assert!(fixture.path("out/a.pptx").exists() && fixture.path("out/b.pptx").exists());
}
