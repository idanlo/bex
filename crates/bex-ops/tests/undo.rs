//! Undo and redo.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use bex_core::{
    backend::Backend,
    error::ErrorKind,
    location::Location,
    testing::{Op, at},
};
use bex_ops::*;
use lab::*;
use proptest::prelude::*;

/// Runs a job, undoes it, redoes it, and undoes it again. Everything has to be exactly as it was each time.
fn there_and_back(real: bool, prepare: impl Fn(&Lab), request: Request) {
    let folder = tempfile::tempdir().unwrap();
    for journal in [None, Some(folder.path().join("journal"))] {
        let lab = Lab::with(real, |setup| setup.journal = journal.clone());
        lab.tree();
        prepare(&lab);
        let before = lab.everything();
        let kind = {
            let job = lab.engine.start(request.clone());
            lab.ends(&job);
            assert!(job.can_undo());
            job.about().kind
        };
        let after = lab.everything();
        assert_ne!(before, after);
        for _ in 0..2 {
            assert_eq!(lab.engine.next_undo().map(|u| u.kind), Some(kind));
            let job = lab.engine.undo().unwrap();
            assert_eq!(
                (job.about().kind, job.about().direction),
                (kind, Direction::Undo)
            );
            let outcome = lab.ends(&job);
            assert_eq!(outcome.problem_count, 0, "{outcome:?}");
            assert_eq!(lab.everything(), before, "undone");
            assert!(lab.engine.next_undo().is_none());

            assert_eq!(lab.engine.next_redo().map(|u| u.kind), Some(kind));
            let outcome = lab.redo();
            assert_eq!(outcome.problem_count, 0, "{outcome:?}");
            assert_eq!(lab.everything(), after, "redone");
            assert!(lab.engine.next_redo().is_none());
        }
    }
}

#[test]
fn copy() {
    for real in BOTH {
        let request = Request::copy([at(r"C:\in"), at(r"C:\in\a.txt")], at(r"C:\out"));
        there_and_back(real, |_| {}, request.clone());
        // Into a folder that has something: only what was added goes.
        there_and_back(
            real,
            |lab| lab.file(r"C:\out\in\sub\own.txt", "own"),
            request,
        );
    }
}

#[test]
fn move_within_a_volume() {
    for real in BOTH {
        let request = Request::move_to([at(r"C:\in")], at(r"C:\out"));
        there_and_back(real, |_| {}, request.clone());
        there_and_back(
            real,
            |lab| lab.file(r"C:\out\in\sub\own.txt", "own"),
            request,
        );
    }
}

#[test]
fn move_to_another_volume() {
    for real in BOTH {
        let items = [at(r"C:\in\sub"), at(r"C:\in\a.txt")];
        let request = Request::move_to(items, at(r"D:\out"));
        there_and_back(real, |_| {}, request.clone());
        there_and_back(
            real,
            |lab| lab.file(r"D:\out\sub\deep\own.txt", "own"),
            request,
        );
    }
}

#[test]
fn what_moves_back_is_as_old_as_before() {
    let folder = tempfile::tempdir().unwrap();
    for journal in [None, Some(folder.path().join("journal"))] {
        for to in [r"C:\out", r"D:\out"] {
            let lab = Lab::with(true, |setup| setup.journal = journal.clone());
            lab.tree();
            // `in` and `in\sub` are there already, so the ones that moved are emptied and go. The way back makes them
            // again.
            lab.file(&format!(r"{to}\in\sub\own.txt"), "own");
            lab.created_long_ago();
            let before = lab.created();
            lab.run(Request::move_to([at(r"C:\in")], at(to)));
            let after = lab.created();
            for _ in 0..2 {
                lab.undo();
                assert_eq!(lab.created(), before, "undone, {to}");
                lab.redo();
                assert_eq!(lab.created(), after, "redone, {to}");
            }
        }
    }
}

#[test]
fn rename_recycle_and_new() {
    for real in BOTH {
        let rename = |from: &str, to: &str| (Source::from(at(from)), to.into());
        there_and_back(
            real,
            |_| {},
            Request::rename_many([
                rename(r"C:\in\a.txt", "c.txt"),
                rename(r"C:\in\sub", "a.txt"),
                rename(r"C:\in\other", "sub"),
            ]),
        );
        there_and_back(
            real,
            |_| {},
            Request::rename(at(r"C:\in\a.txt"), "A.TXT".into()),
        );
        let items = [at(r"C:\in\sub"), at(r"C:\in\a.txt")];
        there_and_back(real, |_| {}, Request::recycle(items));
        there_and_back(real, |_| {}, Request::new_folder(at(r"C:\in"), "n".into()));
        there_and_back(real, |_| {}, Request::new_file(at(r"C:\in"), "n".into()));
    }
}

/// Storage and S3 don't watch their folders: they look again where a job says that something changed.
#[test]
fn the_way_back_says_which_folders_changed() {
    let items = || [at(r"C:\in\a.txt"), at(r"C:\in\sub")];
    let requests = [
        Request::recycle(items()),
        Request::move_to(items(), at(r"C:\out")),
        Request::move_to(items(), at(r"D:\out")),
        Request::copy(items(), at(r"C:\out")),
        Request::rename(at(r"C:\in\a.txt"), "c.txt".into()),
        Request::new_folder(at(r"C:\in"), "n".into()),
    ];
    for request in requests {
        let lab = Lab::new(true);
        lab.tree();
        let there = lab.run(request).folders;
        assert!(!there.is_empty());
        // Folders that something moved out of or into one by one can come on top.
        for (outcome, way) in [(lab.undo(), "undone"), (lab.redo(), "redone")] {
            for folder in &there {
                assert!(outcome.folders.contains(folder), "{way}: {folder:?}");
            }
        }
    }
    let lab = Lab::new(true);
    lab.tree();
    lab.run(Request::recycle(items()));
    assert_eq!(lab.undo().folders, [at(r"C:\in")]);
}

#[test]
fn nothing_happens_if_something_has_changed() {
    type Change = fn(&Lab);
    let copy = || Request::copy([at(r"C:\in")], at(r"C:\out"));
    let move_to = || Request::move_to([at(r"C:\in")], at(r"C:\out"));
    let away = || Request::move_to([at(r"C:\in")], at(r"D:\out"));
    let cases: [(Request, Change, &str); 9] = [
        // Somebody worked on a copy.
        (
            copy(),
            |lab| lab.dated(r"C:\out\in\sub\b.txt", "mine", 1),
            r"C:\out\in\sub",
        ),
        // Somebody put something next to the copies.
        (
            copy(),
            |lab| lab.file(r"C:\out\in\sub\deep\mine.txt", ""),
            r"C:\out\in\sub\deep",
        ),
        (
            Request::copy([at(r"C:\in\a.txt")], at(r"C:\out")),
            |lab| lab.dated(r"C:\out\a.txt", "b", 1),
            r"C:\out\a.txt",
        ),
        // Something else has the old name now.
        (move_to(), |lab| lab.file(r"C:\in", ""), r"C:\in"),
        // It has moved on.
        (
            move_to(),
            |lab| {
                let (from, to) = (at(r"C:\out\in"), at(r"C:\out\there"));
                lab.disk.rename(&from, &to, false).unwrap();
            },
            r"C:\out\in",
        ),
        (
            away(),
            |lab| lab.dated(r"D:\out\in\a.txt", "mine", 1),
            r"D:\out\in",
        ),
        (
            Request::recycle([at(r"C:\in\a.txt")]),
            |lab| lab.file(r"C:\in\a.txt", "another"),
            r"C:\in\a.txt",
        ),
        // The new folder is in use by now.
        (
            Request::new_folder(at(r"C:\in"), "n".into()),
            |lab| lab.file(r"C:\in\n\work of an hour.txt", "text"),
            r"C:\in\n",
        ),
        (
            Request::new_file(at(r"C:\in"), "n".into()),
            |lab| lab.dated(r"C:\in\n", "text", 1),
            r"C:\in\n",
        ),
    ];
    for (request, change, place) in cases {
        let lab = Lab::new(true);
        lab.tree();
        lab.run(request);
        change(&lab);
        let before = lab.everything();
        let outcome = lab.undo();
        assert_eq!(outcome.problem_count, 1, "{place}");
        assert_eq!(outcome.problems[0].kind, ProblemKind::Changed);
        assert_eq!(outcome.problems[0].at, at(place));
        assert_eq!(lab.everything(), before, "{place}");
        // It would never work, so Ctrl+Z goes on to the one before.
        assert!(lab.engine.next_undo().is_none() && lab.engine.next_redo().is_none());
    }
}

/// A file with another name in another folder, by two jobs, and the first of the two ways back held up.
fn two_ways_back() -> (Lab, Everything, bex_core::testing::Gate) {
    let lab = Lab::new(true);
    lab.file(r"C:\in\a.txt", "a");
    let before = lab.everything();
    lab.run(Request::rename(at(r"C:\in\a.txt"), "b.txt".into()));
    lab.run(Request::move_to([at(r"C:\in\b.txt")], at(r"C:\out")));
    let gate = lab.disk.stall(Op::Rename, 1);
    (lab, before, gate)
}

#[test]
fn an_undo_waits_for_the_one_before() {
    // Ctrl+Z twice, on a drive that takes its time.
    let (lab, before, gate) = two_ways_back();
    let after = lab.everything();
    let first = lab.engine.undo().unwrap();
    gate.wait();
    assert!(lab.engine.undo().is_none(), "it has to wait");
    assert!(lab.engine.next_undo().is_some(), "and isn't lost");
    gate.release();
    lab.ends(&first);
    assert!(lab.engine.wait_idle(LONG));
    assert_eq!(lab.everything(), before);
    let jobs = lab.engine.jobs();
    let outcomes: Vec<_> = jobs.iter().filter_map(Job::outcome).collect();
    assert_eq!(outcomes.len(), 4);
    assert!(outcomes.iter().all(|outcome| outcome.problem_count == 0));

    // The same way forward, and back again right after it.
    let gate = lab.disk.stall(Op::Rename, 1);
    let first = lab.engine.redo().unwrap();
    gate.wait();
    assert!(lab.engine.redo().is_none());
    assert!(lab.engine.undo().is_none());
    assert!(lab.engine.redo().is_none());
    gate.release();
    lab.ends(&first);
    assert!(lab.engine.wait_idle(LONG));
    assert_eq!(lab.everything(), after);
}

#[test]
fn what_follows_a_failed_undo_is_forgotten() {
    let (lab, _, _gate) = two_ways_back();
    // Somebody works on it before the first undo gets there.
    let look = lab.disk.stall(Op::Stat, 1);
    let first = lab.engine.undo().unwrap();
    look.wait();
    assert!(lab.engine.undo().is_none());
    lab.dated(r"C:\out\b.txt", "changed", 1);
    look.release();
    let outcome = lab.ends(&first);
    assert_eq!(outcome.problems[0].kind, ProblemKind::Changed);
    assert!(lab.engine.wait_idle(LONG));
    assert_eq!(lab.text(r"C:\out\b.txt").unwrap(), "changed");
    // The rename is still there to be undone, and nobody has tried.
    let next = lab.engine.next_undo().map(|next| next.kind);
    assert_eq!(next, Some(JobKind::Rename));
    assert_eq!(lab.engine.jobs().len(), 3);
}

#[test]
fn an_undo_that_does_not_work_now_can_work_later() {
    let folder = tempfile::tempdir().unwrap();
    for journal in [None, Some(folder.path().to_owned())] {
        for (kind, problem) in [
            (ErrorKind::Offline, ProblemKind::ConnectionLost),
            (ErrorKind::AccessDenied, ProblemKind::NoPermission),
            (ErrorKind::InUse, ProblemKind::InUse),
        ] {
            let lab = Lab::with(true, |setup| setup.journal = journal.clone());
            lab.tree();
            let before = lab.everything();
            let job = lab
                .engine
                .start(Request::move_to([at(r"C:\in\a.txt")], at(r"D:\out")));
            lab.ends(&job);
            lab.disk.refuse(&at(r"D:\out\a.txt"), Some(kind));
            let outcome = lab.undo();
            assert_eq!(outcome.problems[0].kind, problem);
            assert!(job.can_undo(), "{kind:?} says nothing about the file");
            lab.disk.refuse(&at(r"D:\out\a.txt"), None);
            assert_eq!(lab.undo().problem_count, 0);
            assert_eq!(lab.everything(), before);
        }
    }
}

#[test]
fn a_drive_that_is_gone_has_not_changed() {
    let lab = Lab::new(true);
    lab.tree();
    lab.run(Request::move_to([at(r"C:\in\a.txt")], at(r"D:\out")));
    for place in [r"D:\out\a.txt", r"D:\"] {
        lab.disk.refuse(&at(place), Some(ErrorKind::NotFound));
    }
    let outcome = lab.undo();
    assert_eq!(outcome.problems[0].kind, ProblemKind::ConnectionLost);
    assert!(lab.engine.next_undo().is_some());
    // With the drive, but without the file, there is nothing to hope for.
    lab.disk.refuse(&at(r"D:\"), None);
    let outcome = lab.undo();
    assert_eq!(outcome.problems[0].kind, ProblemKind::Changed);
    assert!(lab.engine.next_undo().is_none());
}

#[test]
fn replaced_files_stay() {
    let lab = Lab::new(true);
    lab.dated(r"C:\in\a.txt", "new", 5);
    lab.dated(r"C:\in\b.txt", "b", 5);
    lab.dated(r"C:\out\in\a.txt", "old", 5);
    let request = Request::copy([at(r"C:\in")], at(r"C:\out")).on_conflict(OnConflict::Replace);
    let outcome = lab.run(request);
    assert_eq!((outcome.undo, outcome.not_undoable), (Undoable::Partly, 1));
    lab.undo();
    assert_eq!(lab.below(r"C:\out\in"), ["a.txt"]);
    assert_eq!(lab.text(r"C:\out\in\a.txt").unwrap(), "new");
}

/// What it replaced is gone for good. That is no reason to leave a folder in two halves.
#[test]
fn what_was_moved_goes_back_also_when_it_replaced_something() {
    for to in [r"C:\out", r"D:\out"] {
        let lab = Lab::new(true);
        lab.dated(r"C:\in\a.txt", "new", 5);
        lab.dated(r"C:\in\b.txt", "b", 5);
        let before = lab.everything();
        lab.dated(&format!(r"{to}\in\a.txt"), "old", 5);
        lab.dated(&format!(r"{to}\in\c.txt"), "c", 5);
        let request = Request::move_to([at(r"C:\in")], at(to)).on_conflict(OnConflict::Replace);
        assert_eq!(lab.run(request).undo, Undoable::Partly);
        let after = lab.everything();
        assert_eq!(lab.undo().problem_count, 0, "{to}");
        let mut left = lab.everything();
        left.retain(|(path, _)| !path.starts_with(&format!(r"{to}\in")));
        assert_eq!(left, before, "{to}");
        assert_eq!(lab.below(&format!(r"{to}\in")), ["c.txt"]);

        let redone = lab.engine.redo().unwrap();
        assert_eq!(lab.ends(&redone).undo, Undoable::Yes);
        assert_eq!(lab.everything(), after, "{to}");
    }
}

#[test]
fn a_cancelled_undo_leaves_the_rest_to_undo() {
    let lab = Lab::with(true, |setup| {
        setup.lanes = Some(Lanes { small: 1, large: 0 });
    });
    lab.disk.add_dir(&at(r"D:\out\in"));
    for n in 0..10 {
        lab.file(&format!(r"C:\in\{n}.txt"), "x");
    }
    let before = lab.everything();
    lab.run(Request::move_to([at(r"C:\in")], at(r"D:\out")));
    let commits = lab.disk.calls(Op::Commit);
    let gate = lab.disk.stall(Op::Commit, 5);
    let job = lab.engine.undo().unwrap();
    gate.wait();
    assert_eq!(commits, 10);
    job.cancel();
    gate.release();
    assert!(lab.ends(&job).cancelled);
    let back = lab.below(r"C:\in").len();
    assert!((4..=6).contains(&back), "{back}");
    // Both directions are open: the rest can go back, and what went back can go again.
    assert!(lab.engine.next_redo().is_some());
    assert_eq!(lab.undo().problem_count, 0);
    assert_eq!(lab.everything(), before);
}

#[test]
fn only_the_last_fifty_and_from_any_place() {
    let lab = Lab::new(true);
    lab.disk.add_dir(&at(r"C:\in"));
    let make = |n: u32| Request::new_folder(at(r"C:\in"), format!("{n}").as_str().into());
    let first = lab.engine.start(make(0));
    lab.ends(&first);
    let second = lab.engine.start(make(1));
    lab.ends(&second);
    for n in 2..51 {
        lab.run(make(n));
    }
    assert!(!first.can_undo() && second.can_undo());
    lab.ends(&lab.engine.undo_job(second.id()).unwrap());
    assert!(!second.can_undo());
    assert!(!lab.below(r"C:\in").contains(&"1".to_owned()));
    let mut count = 0;
    while let Some(job) = lab.engine.undo() {
        lab.ends(&job);
        count += 1;
    }
    assert_eq!((count, lab.below(r"C:\in")), (49, vec!["0".to_owned()]));
}

#[test]
fn a_change_after_a_redo_is_noticed_too() {
    let folder = tempfile::tempdir().unwrap();
    for journal in [None, Some(folder.path().to_owned())] {
        for rounds in 1..3 {
            let lab = Lab::with(true, |setup| setup.journal = journal.clone());
            lab.tree();
            lab.run(Request::copy([at(r"C:\in")], at(r"C:\out")));
            for _ in 0..rounds {
                lab.ends(&lab.engine.undo().unwrap());
                assert_eq!(lab.redo().problem_count, 0);
            }
            // The size stays, and so does the folder's own date: only what is in the folder tells.
            lab.dated(r"C:\out\in\sub\deep\c.txt", "new", 19_000);
            let outcome = lab.ends(&lab.engine.undo().unwrap());
            assert_eq!(outcome.problems[0].kind, ProblemKind::Changed);
            assert_eq!(lab.text(r"C:\out\in\sub\deep\c.txt").unwrap(), "new");
            assert_eq!(lab.text(r"C:\out\in\a.txt").unwrap(), "a");
        }
    }
}

#[test]
fn a_job_keeps_its_engine() {
    // As a command line does it: every step is a new engine, and only the job is kept.
    let folder = tempfile::tempdir().unwrap();
    let first = Lab::with(true, |_| {});
    first.tree();
    let disk = std::sync::Arc::new(first.disk.clone());
    let engine = || {
        let lab = Lab::with(true, |s| {
            let disk = disk.clone();
            let local = bex_core::location::Scheme::Local;
            s.backends.register(local, move |_, _| Ok(disk.clone()));
            s.fast_ops = std::sync::Arc::new(MemFast(first.disk.clone(), first.crowd.clone()));
            s.journal = Some(folder.path().to_owned());
            s.keep_history = true;
        });
        lab.engine.load_history();
        lab.engine
    };
    let before = first.everything();
    let request = Request::move_to([at(r"C:\in")], at(r"C:\out"));
    assert_eq!(engine().start(request).wait().undo, Undoable::Yes);
    let after = first.everything();
    for _ in 0..3 {
        let job = engine().undo().unwrap();
        assert_eq!((job.wait().items, first.everything()), (1, before.clone()));
        assert!(engine().next_undo().is_none());
        let job = engine().redo().unwrap();
        assert_eq!((job.wait().items, first.everything()), (1, after.clone()));
        assert!(engine().next_redo().is_none());
    }
}

#[test]
fn a_later_run_can_undo() {
    let folder = tempfile::tempdir().unwrap();
    let setup = |keep| {
        let folder = folder.path().to_owned();
        move |setup: &mut Setup| {
            setup.journal = Some(folder);
            setup.keep_history = keep;
        }
    };
    let lab = Lab::with(true, setup(true));
    lab.tree();
    let before = lab.everything();
    lab.run(Request::move_to([at(r"C:\in")], at(r"D:\out")));
    lab.run(Request::recycle([at(r"D:\out\in\a.txt")]).on_error(OnError::Skip));
    let old_disk = lab.disk.clone();
    let count = || std::fs::read_dir(folder.path()).unwrap().count();
    assert_eq!(count(), 1, "the second did nothing");

    // Another process, with the same disk.
    let mut later = Lab::with(true, |s| {
        setup(true)(s);
        let disk = std::sync::Arc::new(old_disk.clone());
        s.backends
            .register(bex_core::location::Scheme::Local, move |_, _| {
                Ok(disk.clone())
            });
        s.fast_ops = std::sync::Arc::new(MemFast(old_disk.clone(), std::sync::Arc::default()));
    });
    later.disk = old_disk;
    later.engine.load_history();
    later.undo();
    assert_eq!(later.everything(), before);
    later.engine.load_history();
    assert!(later.engine.next_redo().is_some());

    // The app forgets them instead.
    let app = Lab::with(true, setup(false));
    app.run(Request::new_folder(at(r"C:\out"), "n".into()));
    assert_eq!(count(), 1);
}

fn name() -> impl Strategy<Value = String> {
    prop::sample::select(vec!["a", "b", "c", "A", "b (2)", "d.txt"]).prop_map(str::to_owned)
}

/// A path of one to three names below one of three folders.
fn path() -> impl Strategy<Value = String> {
    let root = prop::sample::select(vec![r"C:\in", r"C:\out", r"D:\out"]);
    (root, prop::collection::vec(name(), 1..4))
        .prop_map(|(root, names)| format!(r"{root}\{}", names.join(r"\")))
}

/// The path as the disk spells it: a file made as `A\\b` in a folder `a` is `a\\b`.
fn spelled(lab: &Lab, path: &str) -> String {
    let tree = lab.disk.tree();
    let mut out = String::new();
    for part in path.split('\\') {
        out += part;
        let here = at(&if out.ends_with(':') {
            format!(r"{out}\")
        } else {
            out.clone()
        });
        if let Some(found) = tree.iter().find(|p| at(p).is_same(&here)) {
            out = found.trim_end_matches('\\').to_owned();
        }
        out.push('\\');
    }
    out.pop();
    out
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever tree it is and whatever is done to it: undo brings back exactly what was there.
    #[test]
    fn anything_can_be_undone(
        files in prop::collection::vec((path(), 0u32..4), 1..12),
        item in path(),
        to in path(),
        what in 0..4,
        rule in prop::sample::select(vec![OnConflict::Skip, OnConflict::KeepBoth]),
        real: bool,
    ) {
        let lab = Lab::new(real);
        lab.disk.add_dir(&at(r"C:\in"));
        for (path, size) in &files {
            let path = &spelled(&lab, path);
            let place = at(path);
            // Not below a file, and not over a folder.
            let mut above = place.parent();
            let mut fits = lab.disk.content(&place).is_some() || !lab.disk.tree().iter().any(|p| at(p).is_same(&place));
            while let Some(folder) = above {
                fits &= lab.disk.content(&folder).is_none();
                above = folder.parent();
            }
            if fits && *size > 0 {
                lab.file(path, &"x".repeat(*size as usize));
            } else if fits && lab.disk.content(&place).is_none() {
                lab.disk.add_dir(&place);
            }
        }
        // As a listing shows them: a person can't choose an item by another spelling.
        let item = spelled(&lab, &item);
        let folder: Location = at(&spelled(&lab, &to));
        let before = lab.everything();
        let request = match what {
            0 => Request::copy([at(&item)], folder),
            1 => Request::move_to([at(&item)], folder),
            2 => Request::recycle([at(&item)]),
            _ => Request::rename(at(&item), at(&to).file_name().unwrap()),
        };
        let outcome = lab.run(request.on_conflict(rule).on_error(OnError::Skip));
        let after = lab.everything();
        if outcome.undo == Undoable::No {
            prop_assert_eq!(&before, &after);
        } else {
            let undone = lab.undo();
            prop_assert_eq!(undone.problem_count, 0, "{:?}", undone);
            prop_assert_eq!(lab.everything(), before);
            // Copies on `D:`, where there is no bin, are gone for good.
            if undone.undo == Undoable::Yes {
                let redone = lab.redo();
                prop_assert_eq!(redone.problem_count, 0, "{:?}", redone);
                prop_assert_eq!(lab.everything(), after);
            }
        }
    }
}
