//! Ctrl+Z is about the last thing that was done, also when that can't be undone. It never reaches past it by itself.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use std::time::Duration;

use bex_core::testing::{Op, at};
use bex_ops::*;
use lab::*;

const OLD: &str = r"C:\elsewhere\old.txt";
const NEW: &str = r"C:\elsewhere\new.txt";

/// A disk on which a file was renamed a while ago, in a folder that nobody looks at any more.
fn renamed_before(journal: Option<&std::path::Path>) -> Lab {
    let lab = Lab::with(true, |setup| {
        setup.journal = journal.map(std::path::Path::to_owned);
    });
    lab.file(OLD, "o");
    lab.run(Request::rename(at(OLD), "new.txt".into()));
    lab
}

fn next(lab: &Lab) -> Option<JobKind> {
    lab.engine.next_undo().map(|next| next.kind)
}

/// The first undo says why it can't be done and changes nothing, and only the second one gives the file its old name.
fn is_said_first(lab: &Lab, kind: JobKind, why: NoUndo, what: &str) {
    let before = (lab.everything(), lab.cloud.tree());
    assert_eq!(next(lab), Some(kind), "{what}");
    let job = lab.engine.undo().unwrap();
    let outcome = lab.ends(&job);
    assert_eq!(outcome.no_undo, Some(why), "{what}");
    let done = (outcome.items, outcome.problem_count, outcome.undo);
    assert_eq!(done, (0, 0, Undoable::No), "{what}");
    assert_eq!(job.about().kind, kind, "{what}");
    assert_eq!((lab.everything(), lab.cloud.tree()), before, "{what}");
    assert!(lab.engine.next_redo().is_none(), "{what}");

    assert_eq!(next(lab), Some(JobKind::Rename), "{what}");
    let outcome = lab.undo();
    assert_eq!((outcome.no_undo, outcome.items), (None, 1), "{what}");
    assert!(lab.text(OLD).is_some() && lab.text(NEW).is_none(), "{what}");
    assert_eq!(next(lab), None, "{what}");
}

#[test]
fn a_copy_in_which_every_file_replaced_another() {
    let folder = tempfile::tempdir().unwrap();
    for journal in [None, Some(folder.path())] {
        for count in [1, 3] {
            let lab = renamed_before(journal);
            let files: Vec<_> = (0..count)
                .map(|n| {
                    lab.dated(&format!(r"C:\in\{n}.txt"), "new", 5);
                    lab.dated(&format!(r"C:\out\{n}.txt"), "old", 4);
                    at(&format!(r"C:\in\{n}.txt"))
                })
                .collect();
            let request = Request::copy(files, at(r"C:\out")).on_conflict(OnConflict::Replace);
            let job = lab.engine.start(request);
            let outcome = lab.ends(&job);
            assert_eq!((outcome.undo, outcome.not_undoable), (Undoable::No, count));
            assert!(!job.can_undo());
            is_said_first(&lab, JobKind::Copy, NoUndo::Replaced(count), "copy");
            assert_eq!(lab.text(r"C:\out\0.txt").unwrap(), "new");
        }
    }
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1); // to redo the last rename
}

/// What was moved can go back in any case, so this one is undone, and the rename waits for its turn.
#[test]
fn a_move_that_replaced() {
    for to in [r"C:\out", r"D:\out"] {
        let lab = renamed_before(None);
        lab.dated(r"C:\in\a.txt", "new", 5);
        lab.dated(&format!(r"{to}\a.txt"), "old", 4);
        let request =
            Request::move_to([at(r"C:\in\a.txt")], at(to)).on_conflict(OnConflict::Replace);
        let outcome = lab.run(request);
        assert_eq!((outcome.undo, outcome.not_undoable), (Undoable::Partly, 1));
        assert_eq!(next(&lab), Some(JobKind::Move));
        assert_eq!(lab.undo().items, 1);
        assert_eq!(lab.text(r"C:\in\a.txt").unwrap(), "new");
        assert!(lab.text(NEW).is_some(), "the rename stays");
        assert_eq!(next(&lab), Some(JobKind::Rename));
    }
}

#[test]
fn an_extraction_that_replaced() {
    let lab = renamed_before(None);
    lab.file(r"C:\out\a.txt", "old");
    let disk = lab.disk.clone();
    let extract = move |job: &External| {
        disk.add_file(&at(r"C:\out\a.txt"), "new");
        job.ctl().stats.add_items(1);
        job.replaced(&at(r"C:\out\a.txt"));
        Ok(())
    };
    let (from, to) = (vec![at(r"C:\a.zip")], Some(at(r"C:\out")));
    let job = lab.engine.run(JobKind::Extract, from, to, extract);
    let outcome = lab.ends(&job);
    assert_eq!((outcome.undo, outcome.not_undoable), (Undoable::No, 1));
    is_said_first(&lab, JobKind::Extract, NoUndo::Replaced(1), "extract");
    assert_eq!(lab.text(r"C:\out\a.txt").unwrap(), "new");
}

#[test]
fn a_delete_for_good() {
    for place in [r"C:\in\a.txt", r"C:\in"] {
        let lab = renamed_before(None);
        lab.tree();
        lab.run(Request::delete([at(place)]));
        is_said_first(&lab, JobKind::Delete, NoUndo::Deleted, place);
    }
    // The bin didn't take it, and the person has said that it may go.
    let lab = renamed_before(None);
    lab.file(r"D:\out\a.txt", "a");
    let job = lab.engine.start(Request::recycle([at(r"D:\out\a.txt")]));
    let question = lab.asks(&job)[0].id;
    assert!(job.answer(question, Answer::DeletePermanently));
    assert_eq!(lab.ends(&job).undo, Undoable::No);
    is_said_first(&lab, JobKind::Recycle, NoUndo::Deleted, "no bin");
}

#[test]
fn a_copy_as_an_administrator() {
    let lab = renamed_before(None);
    lab.dated(r"C:\in\a.txt", "new", 5);
    lab.dated(&format!(r"{LOCKED}\a.txt"), "old", 4);
    let request = Request::copy([at(r"C:\in\a.txt")], at(LOCKED)).on_conflict(OnConflict::Replace);
    let job = lab.engine.start(request);
    let questions = lab.asks(&job);
    assert!(problem(&questions[0]).can_elevate);
    let yes = Answer::AsAdministrator(bex_platform::Owner::NONE);
    assert!(job.answer(questions[0].id, yes));
    let outcome = lab.ends(&job);
    assert_eq!((outcome.undo, outcome.not_undoable), (Undoable::No, 1));
    is_said_first(&lab, JobKind::Copy, NoUndo::Replaced(1), "administrator");
    assert_eq!(lab.text(&format!(r"{LOCKED}\a.txt")).unwrap(), "new");
}

#[test]
fn everything_in_s3() {
    let bucket = || at("s3://bucket/");
    let there = || at("s3://bucket/in/a.txt");
    let upload = || Request::copy([at(r"C:\in")], bucket());
    let replace = || upload().on_conflict(OnConflict::Replace);
    let cases: [(&str, bool, Request, JobKind, NoUndo, u64); 9] = [
        ("upload", false, upload(), JobKind::Copy, NoUndo::InS3, 0),
        // Five files, in a folder that was there.
        ("replaces", true, replace(), JobKind::Copy, NoUndo::InS3, 5),
        (
            "moves in",
            false,
            Request::move_to([at(r"C:\in\a.txt")], bucket()),
            JobKind::Move,
            NoUndo::InS3,
            0,
        ),
        (
            "an empty folder",
            false,
            Request::copy([at(r"C:\in\empty")], bucket()),
            JobKind::Copy,
            NoUndo::InS3,
            0,
        ),
        (
            "moves out",
            true,
            Request::move_to([at("s3://bucket/in/")], at(r"C:\out")),
            JobKind::Move,
            NoUndo::InS3,
            0,
        ),
        (
            "moves one out",
            true,
            Request::move_to([there()], at(r"C:\out")),
            JobKind::Move,
            NoUndo::InS3,
            0,
        ),
        (
            "renames",
            true,
            Request::rename(there(), "b.txt".into()),
            JobKind::Rename,
            NoUndo::InS3,
            0,
        ),
        (
            "makes a folder",
            false,
            Request::new_folder(bucket(), "n".into()),
            JobKind::NewFolder,
            NoUndo::InS3,
            0,
        ),
        (
            "deletes",
            true,
            Request::delete([at("s3://bucket/in/")]),
            JobKind::Delete,
            NoUndo::Deleted,
            1,
        ),
    ];
    for (what, has_objects, request, kind, why, gone) in cases {
        let lab = renamed_before(None);
        lab.tree();
        if has_objects {
            lab.run(upload());
            assert!(lab.engine.undo().is_some(), "{what}");
            assert!(lab.engine.wait_idle(LONG));
        }
        let outcome = lab.run(request);
        assert_eq!(outcome.problem_count, 0, "{what}: {outcome:?}");
        let end = (outcome.undo, outcome.not_undoable);
        assert_eq!(end, (Undoable::No, gone), "{what}");
        is_said_first(&lab, kind, why, what);
    }
}

#[test]
fn what_was_cancelled_half_way() {
    fn cancelled(lab: &Lab, request: Request, op: Op, call: usize) -> Outcome {
        let gate = lab.disk.stall(op, call);
        let job = lab.engine.start(request);
        gate.wait();
        job.cancel();
        gate.release();
        let outcome = lab.ends(&job);
        assert!(outcome.cancelled);
        outcome
    }
    // One of two files has replaced another one when the person stops it.
    let lab = Lab::with(true, |setup| {
        setup.lanes = Some(Lanes { small: 1, large: 0 });
    });
    lab.file(OLD, "o");
    lab.run(Request::rename(at(OLD), "new.txt".into()));
    for name in ["a.txt", "b.txt"] {
        lab.dated(&format!(r"C:\in\{name}"), "new", 5);
        lab.dated(&format!(r"C:\out\{name}"), "old", 4);
    }
    let files = [at(r"C:\in\a.txt"), at(r"C:\in\b.txt")];
    let request = Request::copy(files, at(r"C:\out")).on_conflict(OnConflict::Replace);
    let outcome = cancelled(&lab, request, Op::Write, 2);
    assert_eq!((outcome.undo, outcome.not_undoable), (Undoable::No, 1));
    is_said_first(&lab, JobKind::Copy, NoUndo::Replaced(1), "a copy");

    // A delete for good that has begun, and one that has not.
    for (after, begun) in [(3, true), (1, false)] {
        let lab = renamed_before(None);
        lab.tree();
        let request = Request::delete([at(r"C:\in")]);
        let op = if begun { Op::Delete } else { Op::List };
        let outcome = cancelled(&lab, request, op, after);
        assert_eq!(outcome.not_undoable, u64::from(begun));
        if begun {
            is_said_first(&lab, JobKind::Delete, NoUndo::Deleted, "a delete");
        } else {
            assert_eq!(next(&lab), Some(JobKind::Rename), "nothing was deleted");
        }
    }

    // Stopped before it did anything: the rename is still the last thing that was done.
    let lab = renamed_before(None);
    lab.dated(r"C:\in\a.txt", "new", 5);
    lab.dated(r"C:\out\a.txt", "old", 4);
    let request = Request::copy([at(r"C:\in\a.txt")], at(r"C:\out"));
    let job = lab.engine.start(request);
    lab.asks(&job);
    job.cancel();
    lab.ends(&job);
    assert_eq!(next(&lab), Some(JobKind::Rename));
}

#[test]
fn what_did_nothing_takes_no_place() {
    let lab = renamed_before(None);
    lab.dated(r"C:\in\a.txt", "new", 1);
    lab.dated(r"C:\out\a.txt", "old", 2);
    let file = || [at(r"C:\in\a.txt")];
    let skipped = Request::copy(file(), at(r"C:\out")).on_conflict(OnConflict::Skip);
    assert_eq!(lab.run(skipped).skipped, 1);
    lab.run(Request::move_to(file(), at(r"C:\in"))); // it is there already
    let failed = Request::new_folder(at(r"C:\"), "in".into()).on_conflict(OnConflict::Fail);
    assert_eq!(lab.run(failed).problem_count, 1);
    assert_eq!(next(&lab), Some(JobKind::Rename));
}

/// Ctrl+Z twice, or held down: nobody has read by then that the copy stays.
#[test]
fn an_undo_that_comes_too_early_does_not_count() {
    for changed in [false, true] {
        let lab = Lab::with(true, |setup| setup.reading = Duration::from_millis(300));
        lab.file(OLD, "o");
        lab.run(Request::rename(at(OLD), "new.txt".into()));
        lab.dated(r"C:\in\a.txt", "new", 5);
        if !changed {
            lab.dated(r"C:\out\a.txt", "old", 4);
        }
        let copy = Request::copy([at(r"C:\in\a.txt")], at(r"C:\out"));
        lab.run(copy.on_conflict(OnConflict::Replace));
        if changed {
            lab.dated(r"C:\out\a.txt", "somebody worked on it", 6);
        }
        let first = lab.engine.undo().unwrap();
        lab.engine.undo(); // while the first one runs, or right after it
        let outcome = lab.ends(&first);
        assert_eq!(outcome.no_undo.is_some(), !changed);
        assert_eq!(outcome.problem_count, usize::from(changed));
        // Each of them starts the time again.
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(120));
            assert!(lab.engine.undo().is_none());
        }
        assert!(lab.engine.wait_idle(LONG));
        assert!(lab.text(NEW).is_some(), "the rename stays");
        std::thread::sleep(Duration::from_millis(350));
        assert_eq!(lab.undo().items, 1);
        assert!(lab.text(OLD).is_some());
    }
}

/// The copy still runs when the person changes their mind.
#[test]
fn a_job_that_is_not_finished() {
    let lab = renamed_before(None);
    lab.file(r"C:\in\a.txt", "a");
    let copy = || Request::copy([at(r"C:\in\a.txt")], at(r"C:\out"));
    let gate = lab.disk.stall(Op::Commit, 1);
    let job = lab.engine.start(copy());
    gate.wait();
    assert_eq!(next(&lab), Some(JobKind::Copy));
    let said = lab.undo();
    assert_eq!(said.no_undo, Some(NoUndo::NotFinished));
    assert!(lab.text(NEW).is_some(), "the rename stays");
    gate.release();
    lab.ends(&job);
    // Now it can be undone, and comes first.
    assert_eq!(lab.undo().items, 1);
    assert!(lab.text(r"C:\out\a.txt").is_none());
    assert_eq!(next(&lab), Some(JobKind::Rename));

    // What was done after it started is newer, and who asks again means what was before.
    let gate = lab.disk.stall(Op::Commit, 1);
    let job = lab.engine.start(copy());
    gate.wait();
    lab.run(Request::new_folder(at(r"C:\in"), "n".into()));
    assert_eq!(next(&lab), Some(JobKind::NewFolder));
    assert_eq!(lab.undo().items, 1);
    assert_eq!(lab.undo().no_undo, Some(NoUndo::NotFinished));
    assert_eq!(next(&lab), Some(JobKind::Rename));
    assert_eq!(lab.undo().items, 1);
    assert!(lab.text(OLD).is_some());
    gate.release();
    lab.ends(&job);
}

/// The same the other way: what an undo deleted for good can't be done again, and a redo doesn't reach past it.
#[test]
fn a_redo_says_it_too() {
    let lab = Lab::new(true);
    lab.file(r"C:\in\a.txt", "a");
    lab.run(Request::copy([at(r"C:\in\a.txt")], at(r"D:\out"))); // where there is no bin
    lab.run(Request::new_folder(at(r"C:\in"), "n".into()));
    assert_eq!(lab.undo().items, 1);
    assert_eq!(lab.undo().undo, Undoable::No);
    let before = lab.everything();
    let redo = lab.engine.next_redo().map(|next| next.kind);
    assert_eq!(redo, Some(JobKind::Copy));
    assert_eq!(lab.redo().no_undo, Some(NoUndo::Deleted));
    assert_eq!(lab.everything(), before);
    assert_eq!(lab.redo().items, 1);
    assert!(lab.below(r"C:\in").contains(&"n".to_owned()));
}
