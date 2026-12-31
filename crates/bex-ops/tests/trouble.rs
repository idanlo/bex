//! Conflicts, errors, pausing, cancelling and waiting.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use std::{
    collections::BTreeMap,
    io::Read,
    ops::{ControlFlow, Range},
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::Duration,
};

use bex_core::{
    backend::{Backend, Caps, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, Extra, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::{Cancel, JobCtl},
    location::{ConnId, Location, Scheme},
    path::LocalPath,
    testing::{MemBackend, Op, at},
};
use bex_ops::*;
use bex_platform::FastOps;
use lab::*;

/// Three files that meet another of the same name, one newer, one older, one the same, and one that meets nobody.
fn conflicts(real: bool) -> (Lab, Job) {
    let lab = Lab::new(real);
    lab.dated(r"C:\in\newer.txt", "new content", 20);
    lab.dated(r"C:\in\older.txt", "new content", 5);
    lab.dated(r"C:\in\same.txt", "old", 10);
    lab.dated(r"C:\in\free.txt", "free", 1);
    for name in ["newer", "older", "same"] {
        lab.dated(&format!(r"D:\out\in\{name}.txt"), "old", 10);
    }
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
    (lab, job)
}

fn contents(lab: &Lab) -> BTreeMap<String, String> {
    lab.below(r"D:\out\in")
        .into_iter()
        .map(|name| {
            let text = lab.text(&format!(r"D:\out\in\{name}")).unwrap();
            (name, text)
        })
        .collect()
}

fn expect(lab: &Lab, expected: &[(&str, &str)]) {
    let expected = expected
        .iter()
        .map(|(name, text)| (format!("{name}.txt"), (*text).to_owned()))
        .collect();
    assert_eq!(contents(lab), expected);
}

const NEW: &str = "new content";

#[test]
fn files_without_a_conflict_go_first() {
    for real in BOTH {
        let (lab, job) = conflicts(real);
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 3);
        expect(
            &lab,
            &[
                ("free", "free"),
                ("newer", "old"),
                ("older", "old"),
                ("same", "old"),
            ],
        );
        for question in &questions {
            let conflict = conflict(question);
            let name = conflict.new.name.display().into_owned();
            let (age, suggested) = match &*name {
                "newer.txt" => (Age::Newer, Answer::Replace),
                "older.txt" => (Age::Older, Answer::Skip),
                _ => (Age::Identical, Answer::Skip),
            };
            assert_eq!(
                (conflict.age(), conflict.suggested()),
                (age, suggested),
                "{name}"
            );
            assert_eq!(conflict.from, at(&format!(r"C:\in\{name}")));
            assert_eq!(conflict.to, at(&format!(r"D:\out\in\{name}")));
            assert_eq!(conflict.old.size, 3);
        }
        // Nobody waits on a thread for a person who may come back tomorrow.
        assert_eq!(job.status().questions, 3);
        job.cancel();
        assert!(lab.ends(&job).cancelled);
    }
}

#[test]
fn one_answer_for_each() {
    for real in BOTH {
        let (lab, job) = conflicts(real);
        for question in lab.asks(&job) {
            let answer = match &*conflict(&question).new.name.display() {
                "newer.txt" => Answer::Replace,
                "older.txt" => Answer::KeepBoth,
                _ => Answer::Rename("other.txt".into()),
            };
            assert!(
                !job.answer(question.id, Answer::ChangeAnyway),
                "doesn't fit"
            );
            assert!(job.answer(question.id, answer.clone()));
            assert!(!job.answer(question.id, answer), "is answered already");
        }
        let outcome = lab.ends(&job);
        expect(
            &lab,
            &[
                ("free", "free"),
                ("newer", NEW),
                ("older", "old"),
                ("older (2)", NEW),
                ("other", "old"),
                ("same", "old"),
            ],
        );
        assert_eq!((outcome.items, outcome.skipped), (5, 0));
        assert_eq!(outcome.undo, Undoable::Partly);
    }
}

#[test]
fn one_answer_for_all() {
    type Files<'a> = &'a [(&'a str, &'a str)];
    let free = ("free", "free");
    let cases: [(OnConflict, u64, Files); 4] = [
        (
            OnConflict::Replace,
            0,
            &[free, ("newer", NEW), ("older", NEW), ("same", "old")],
        ),
        (
            OnConflict::Skip,
            3,
            &[free, ("newer", "old"), ("older", "old"), ("same", "old")],
        ),
        (
            OnConflict::ReplaceOlder,
            2,
            &[free, ("newer", NEW), ("older", "old"), ("same", "old")],
        ),
        (
            OnConflict::KeepBoth,
            0,
            &[
                free,
                ("newer", "old"),
                ("newer (2)", NEW),
                ("older", "old"),
                ("older (2)", NEW),
                ("same", "old"),
                ("same (2)", "old"),
            ],
        ),
    ];
    for real in BOTH {
        for (rule, skipped, expected) in cases {
            let (lab, job) = conflicts(real);
            lab.asks(&job);
            job.answer_conflicts(rule);
            let outcome = lab.ends(&job);
            expect(&lab, expected);
            assert_eq!(outcome.skipped, skipped, "{rule:?}");
            assert_eq!(outcome.problem_count, 0);
            assert_eq!(job.status().fraction, Some(1.0));
        }
    }
}

#[test]
fn a_failed_replacement_keeps_the_old_file() {
    for real in BOTH {
        for op in [Op::OpenRead, Op::Read, Op::OpenWrite, Op::Write, Op::Commit] {
            let lab = Lab::new(real);
            lab.file(r"C:\a.txt", &"new".repeat(2000));
            lab.file(r"D:\out\a.txt", "old");
            lab.disk.fail(
                op,
                if op == Op::OpenWrite { 2 } else { 1 },
                ErrorKind::Other,
            );
            let request =
                Request::copy([at(r"C:\a.txt")], at(r"D:\out")).on_conflict(OnConflict::Replace);
            let job = lab.engine.start(request);
            let questions = lab.asks(&job);
            assert_eq!(problem(&questions[0]).kind, ProblemKind::Other);
            assert_eq!(lab.below(r"D:\out"), ["a.txt"]);
            assert_eq!(lab.text(r"D:\out\a.txt").unwrap(), "old");
            assert_eq!(job.status().progress.bytes_done, 0, "taken back");

            job.retry_problems();
            let outcome = lab.ends(&job);
            assert_eq!(lab.text(r"D:\out\a.txt").unwrap().len(), 6000);
            assert_eq!((outcome.bytes, outcome.items), (6000, 1));
        }
    }
}

#[test]
fn a_folder_never_replaces_a_file_or_the_other_way_round() {
    for real in BOTH {
        for how in [Request::copy, Request::move_to] {
            let lab = Lab::new(real);
            lab.file(r"C:\in\x\inside.txt", "inside");
            lab.file(r"C:\in\y", "file");
            lab.file(r"D:\out\in\x", "file");
            lab.file(r"D:\out\in\y\inside.txt", "inside");
            let request = how([at(r"C:\in")], at(r"D:\out")).on_conflict(OnConflict::Replace);
            let job = lab.engine.start(request);
            let questions = lab.asks(&job);
            assert_eq!(questions.len(), 2);
            for question in questions {
                assert_eq!(problem(&question).kind, ProblemKind::FolderAndFile);
                assert!(job.answer(question.id, Answer::KeepBoth));
            }
            lab.ends(&job);
            assert_eq!(
                lab.below(r"D:\out\in"),
                [
                    "x",
                    "x (2)",
                    r"x (2)\inside.txt",
                    "y",
                    "y (2)",
                    r"y\inside.txt",
                ]
            );
        }
    }
}

#[test]
fn a_file_in_use_is_tried_again() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        lab.disk.refuse(&at(r"C:\in\a.txt"), Some(ErrorKind::InUse));
        let job = lab
            .engine
            .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
        thread::sleep(Duration::from_millis(250));
        assert_eq!(job.status().questions, 0, "it is still trying");
        lab.disk.refuse(&at(r"C:\in\a.txt"), None);
        assert_eq!(lab.ends(&job).problem_count, 0);

        // It stays in use this time.
        lab.disk
            .refuse(&at(r"C:\in\sub\b.txt"), Some(ErrorKind::InUse));
        let job = lab
            .engine
            .start(Request::copy([at(r"C:\in")], at(r"C:\out")));
        let questions = lab.asks(&job);
        let problem = problem(&questions[0]);
        assert_eq!(problem.kind, ProblemKind::InUse);
        assert_eq!(problem.programs(), ["PowerPoint"]);
        assert_eq!(lab.below(r"C:\out\in").len(), 8, "the rest is there");
        lab.disk.refuse(&at(r"C:\in\sub\b.txt"), None);
        assert!(job.answer(questions[0].id, Answer::TryAgain));
        assert_eq!(lab.ends(&job).items, 10);
    }
}

#[test]
fn a_program_that_closes_lets_the_delete_go_on() {
    let lab = Lab::new(true);
    lab.tree();
    let held = [at(r"C:\in\a.txt"), at(r"C:\in\sub\b.txt")];
    let refuse = |what| held.iter().for_each(|at| lab.disk.refuse(at, what));
    refuse(Some(ErrorKind::InUse));
    let job = lab.engine.start(Request::delete([at(r"C:\in")]));
    let until = |what: &str, is: &dyn Fn() -> bool| {
        for _ in 0..500 {
            if is() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("never happens: {what}");
    };
    let closing = || {
        let questions = job.questions();
        questions.iter().filter(|one| problem(one).closing).count()
    };
    until("both are asked about", &|| job.questions().len() == 2);
    let asked = || lab.crowd.asked_to_close.load(Relaxed);

    // Cancel in the program: the questions are as they were, and nothing is gone.
    job.close_programs(job.questions()[0].id);
    assert_eq!(closing(), 2, "one program holds both");
    job.close_programs(job.questions()[1].id); // a second press asks nobody again
    until("it gives up", &|| closing() == 0);
    assert_eq!((asked(), job.questions().len()), (2, 2));
    let is_gone = |at| {
        let stat = lab.disk.stat(at);
        stat.is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    assert!(!held.iter().any(is_gone));

    // It closes.
    job.close_programs(job.questions()[0].id);
    refuse(None);
    lab.crowd.has_closed.store(true, Relaxed);
    until("both go on", &|| job.questions().is_empty());
    assert_eq!(lab.ends(&job).problem_count, 0);
    assert!(held.iter().all(is_gone));
}

#[test]
fn a_full_disk_stops_everything_until_there_is_room() {
    for real in BOTH {
        let lab = Lab::with(real, |setup| {
            setup.lanes = Some(Lanes { small: 1, large: 0 });
        });
        for n in 0..20 {
            lab.file(&format!(r"C:\in\{n:02}.bin"), &"x".repeat(100));
        }
        lab.disk.set_capacity(2_750);
        let job = lab
            .engine
            .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 1, "one question, not thirteen");
        let problem = problem(&questions[0]);
        assert_eq!(problem.kind, ProblemKind::DiskFull);
        assert_eq!(lab.below(r"D:\out\in").len(), 7);
        assert_eq!(problem.needs, 1_300);
        lab.disk.set_capacity(1_000_000);
        assert!(job.answer(questions[0].id, Answer::TryAgain));
        assert_eq!(lab.ends(&job).items, 21);
        assert_eq!(lab.below(r"D:\out\in").len(), 20);

        // Without a person to ask, the job ends there.
        lab.disk.set_capacity(4_350);
        let request = Request::copy([at(r"C:\in")], at(r"C:\out")).on_error(OnError::Skip);
        let outcome = lab.run(request);
        assert!(outcome.cancelled);
        assert_eq!(outcome.problems[0].kind, ProblemKind::DiskFull);
    }
}

#[test]
fn a_lost_connection_is_tried_again() {
    let lab = Lab::new(false);
    lab.tree();
    lab.cloud.fail(Op::Commit, 2, ErrorKind::Offline);
    let outcome = lab.run(Request::copy([at(r"C:\in")], at("s3://bucket/")));
    assert_eq!((outcome.problem_count, outcome.bytes), (0, 11_004));
}

#[test]
fn a_listing_that_breaks_off_goes_on() {
    for real in BOTH {
        type Start = fn() -> Request;
        let moves: Start = || Request::move_to([at(r"C:\in")], at(r"D:\out"));
        let merges: Start = || Request::move_to([at(r"C:\in")], at(r"C:\out"));
        let copies: Start = || Request::copy([at(r"C:\in")], at(r"D:\out"));
        let deletes: Start = || Request::delete([at(r"C:\in")]);
        for (request, target) in [
            (moves, r"D:\out\in"),
            (merges, r"C:\out\in"),
            (copies, r"D:\out\in"),
            (deletes, ""),
        ] {
            if target.is_empty() && !real {
                continue; // one call to the server
            }
            let lab = Lab::new(real);
            for n in 0..50 {
                lab.file(&format!(r"C:\in\{n:02}.txt"), "x");
            }
            lab.disk.add_dir(&at(r"C:\out\in"));
            lab.disk.set_batch(10);
            lab.disk.fail(Op::Batch, 4, ErrorKind::Other);
            let job = lab.engine.start(request());
            let questions = lab.asks(&job);
            assert_eq!(problem(&questions[0]).at, at(r"C:\in"));
            assert_eq!(job.status().progress.items_done, 30);
            job.retry_problems();
            // The first thirty may have gone, so nobody can count past them.
            let outcome = lab.ends(&job);
            assert_eq!((outcome.items, outcome.skipped), (51, 0), "{outcome:?}");
            assert_eq!(lab.below(target).len() % 50, 0);
            let stays = lab.disk.stat(&at(r"C:\in")).is_ok();
            assert_eq!(stays, job.about().kind == JobKind::Copy);
        }
    }
}

#[test]
fn what_comes_into_a_folder_while_it_moves_is_told() {
    for target in [r"D:\out", r"C:\out"] {
        let lab = Lab::new(true);
        lab.tree();
        lab.disk.add_dir(&at(r"C:\out\in\sub"));
        // After the listing of `sub`, which is what makes it late.
        let disk = lab.disk.clone();
        *lab.crowd.after_copy.lock().unwrap() = Some(Box::new(move |to| {
            if to.to_string().ends_with("b.txt") {
                disk.add_file(&at(r"C:\in\sub\late.txt"), "late");
            }
            Ok(())
        }));
        let request = Request::move_to([at(r"C:\in")], at(target));
        let outcome = lab.run(request);
        assert_eq!(lab.below(r"C:\in"), ["sub", r"sub\late.txt"], "{target}");
        assert_eq!(outcome.problem_count, 1);
        let problem = &outcome.problems[0];
        assert_eq!(
            (problem.kind, &problem.at),
            (ProblemKind::Changed, &at(r"C:\in\sub"))
        );
    }
}

/// `E:` can't hold a second stream. A copy leaves the original as it is, so only a move has to ask.
#[test]
fn a_move_that_would_lose_data_asks() {
    for to in [r"E:\out", "s3://bucket/x/"] {
        let lab = Lab::new(true);
        for name in ["plain.txt", "streams 1.txt", "streams 2.txt"] {
            lab.file(&format!(r"C:\in\{name}"), "x");
        }
        assert_eq!(
            lab.run(Request::copy([at(r"C:\in")], at(to))).problem_count,
            0
        );
        let move_to = || Request::move_to([at(r"C:\in")], at(to)).on_conflict(OnConflict::Replace);
        let job = lab.engine.start(move_to());
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 2);
        assert_eq!(lab.below(r"C:\in").len(), 2);
        assert!(!job.answer(questions[0].id, Answer::ChangeAnyway));
        for (question, answer) in questions.iter().zip([Answer::GoOn, Answer::Skip]) {
            assert_eq!(problem(question).kind, ProblemKind::LosesData);
            assert!(job.answer(question.id, answer));
        }
        assert_eq!(lab.ends(&job).skipped, 1);
        assert_eq!(lab.below(r"C:\in").len(), 1);
        let outcome = lab.run(move_to().on_error(OnError::Skip));
        assert_eq!(outcome.problems[0].kind, ProblemKind::LosesData);
        assert_eq!(lab.below(r"C:\in").len(), 1);
    }
}

#[test]
fn a_read_only_file_is_replaced_only_if_the_person_wants() {
    let lab = Lab::new(true);
    lab.file(r"C:\a.txt", "new");
    lab.file(r"D:\out\a.txt", "old");
    let target = at(r"D:\out\a.txt");
    lab.disk.edit(&target, |e| e.attrs.insert(Attrs::READ_ONLY));
    lab.disk.refuse(&target, Some(ErrorKind::AccessDenied));
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\a.txt")], at(r"D:\out")).on_conflict(OnConflict::Replace));
    // The disk in memory refuses to say anything about it either, so this is a plain "no permission" there. The
    // read-only case itself is tested on Windows.
    let questions = lab.asks(&job);
    assert_eq!(problem(&questions[0]).kind, ProblemKind::NoPermission);
    job.skip_problems();
    let outcome = lab.ends(&job);
    assert_eq!((outcome.skipped, outcome.problem_count), (1, 0));
    assert_eq!(lab.text(r"D:\out\a.txt").unwrap(), "old");
}

#[test]
fn without_a_bin_nothing_is_deleted() {
    let lab = Lab::new(true);
    lab.file(r"D:\old.bak", "x");
    lab.file(r"C:\a.txt", "a");
    lab.cloud.add_file(&at("s3://bucket/k"), "k");
    let items = [at(r"D:\old.bak"), at(r"C:\a.txt"), at("s3://bucket/k")];
    let job = lab.engine.start(Request::recycle(items));
    let questions = lab.asks(&job);
    assert_eq!(questions.len(), 2);
    assert!(lab.text(r"D:\old.bak").is_some());
    assert!(lab.text(r"C:\a.txt").is_none());
    assert_eq!(job.status().progress.items_done, 1);
    for question in questions {
        assert_eq!(problem(&question).kind, ProblemKind::NoRecycleBin);
        assert!(job.answer(question.id, Answer::DeletePermanently));
    }
    let outcome = lab.ends(&job);
    assert_eq!(outcome.undo, Undoable::Partly);
    assert!(lab.text(r"D:\old.bak").is_none());
    assert!(lab.cloud.content(&at("s3://bucket/k")).is_none());
}

#[test]
fn what_does_not_fit_in_the_bin_is_asked_about() {
    let lab = Lab::new(true);
    lab.disk
        .add_file(&at(r"C:\in\big.iso"), vec![0; BIN as usize + 1]);
    lab.file(r"C:\in\small.txt", "x");
    let items = [at(r"C:\in\big.iso"), at(r"C:\in\small.txt")];
    let job = lab.engine.start(Request::recycle(items));
    let questions = lab.asks(&job);
    let problem = problem(&questions[0]);
    assert_eq!(
        (problem.kind, problem.error.reason()),
        (ProblemKind::NoRecycleBin, Some(Reason::TooLarge))
    );
    assert_eq!(lab.below(r"C:\in"), ["big.iso"]);
    job.answer(questions[0].id, Answer::Skip);
    assert_eq!(lab.ends(&job).skipped, 1);
    assert_eq!(lab.below(r"C:\in"), ["big.iso"]);
}

/// Somebody saves a file while it is moved to another place. What they saved has to arrive.
#[test]
fn a_file_that_changes_while_it_is_moved() {
    for (cloud, changes) in [(false, 1), (false, 9), (true, 1), (true, 9)] {
        let lab = Lab::new(true);
        lab.file(r"C:\in\a.txt", "old");
        let (disk, mut left) = (lab.disk.clone(), changes);
        *lab.crowd.before_copy.lock().unwrap() = Some(Box::new(move |_| {
            if left > 0 {
                left -= 1;
                disk.add_file(&at(r"C:\in\a.txt"), format!("saved, {left} to go"));
                disk.edit(&at(r"C:\in\a.txt"), |e| {
                    e.modified = Time::from_unix(1_700_000_000 - left * 60, 0)
                });
            }
        }));
        let to = if cloud { "s3://bucket/x/" } else { r"D:\out" };
        let outcome = lab.run(Request::move_to([at(r"C:\in\a.txt")], at(to)));
        let copy = outcome.results[0].clone();
        let copy = if cloud { &lab.cloud } else { &lab.disk }.content(&copy);
        let what = format!("cloud {cloud}, {changes} changes");
        if changes == 1 {
            assert_eq!(copy.unwrap(), b"saved, 0 to go", "{what}");
            assert!(lab.text(r"C:\in\a.txt").is_none(), "{what}");
            assert_eq!((outcome.items, outcome.problem_count), (1, 0), "{what}");
        } else {
            // It never stands still. So it stays where it is, and that is said.
            assert_eq!(outcome.problems[0].kind, ProblemKind::Changed, "{what}");
            assert!(lab.text(r"C:\in\a.txt").is_some(), "{what}");
            assert_eq!((outcome.items, outcome.skipped), (0, 1), "{what}");
        }
    }
}

#[test]
fn a_folder_that_only_administrators_may_delete() {
    let lab = Lab::new(true);
    for n in 0..30 {
        lab.file(&format!(r"{LOCKED}\sub\{n}.txt"), "x");
    }
    lab.file(r"C:\in\mine.txt", "x");
    let before = lab.everything();
    let request = Request::delete([at(LOCKED), at(r"C:\in")]);
    let job = lab.engine.start(request);
    // One question for the folder, before anything in it is gone. The other folder doesn't wait for the answer.
    let questions = lab.asks(&job);
    assert_eq!(questions.len(), 1);
    let problem = problem(&questions[0]);
    assert_eq!(
        (problem.kind, problem.can_elevate),
        (ProblemKind::NoPermission, true)
    );
    assert_eq!(problem.at, at(LOCKED));
    assert_eq!(
        lab.below(LOCKED).len(),
        before
            .iter()
            .filter(|(path, _)| path.starts_with(LOCKED))
            .count()
            - 1
    );
    assert!(lab.below(r"C:\in").is_empty());
    assert!(job.answer(
        questions[0].id,
        Answer::AsAdministrator(bex_platform::Owner::NONE)
    ));
    let outcome = lab.ends(&job);
    assert_eq!((outcome.skipped, outcome.problem_count), (0, 0));
    assert!(
        lab.everything()
            .iter()
            .all(|(path, _)| !path.starts_with(LOCKED))
    );
    assert_eq!(
        lab.crowd.prompts.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

/// To the bin and out of it again, with one prompt each time, and nothing gets lost when the answer is no.
#[test]
fn recycling_where_only_administrators_may_delete() {
    let lab = Lab::new(true);
    let items = ["a.txt", "b.txt", "team"].map(|name| at(&format!(r"{LOCKED}\{name}")));
    lab.file(r"C:\locked\a.txt", "a");
    lab.file(r"C:\locked\b.txt", "b");
    lab.file(r"C:\locked\team\c.txt", "c");
    lab.file(r"C:\in\mine.txt", "x");
    let before = lab.everything();
    let prompts = || lab.crowd.prompts.load(std::sync::atomic::Ordering::Relaxed);
    let elevate = |job: &bex_ops::Job| {
        let questions = lab.asks(job);
        assert_eq!(questions.len(), 3);
        assert!(questions.iter().all(|question| {
            let problem = problem(question);
            (problem.kind, problem.can_elevate) == (ProblemKind::NoPermission, true)
        }));
        let yes = Answer::AsAdministrator(bex_platform::Owner::NONE);
        let all = questions
            .iter()
            .map(|question| (question.id, yes.clone()))
            .collect::<Vec<_>>();
        assert_eq!(job.answer_many(all), 3);
        lab.ends(job)
    };
    let mut all = items.to_vec();
    all.push(at(r"C:\in\mine.txt"));
    let job = lab.engine.start(Request::recycle(all));
    let outcome = elevate(&job);
    assert_eq!(
        (outcome.items, outcome.skipped, outcome.problem_count),
        (4, 0, 0)
    );
    assert_eq!(prompts(), 1);
    assert!(lab.below(LOCKED).is_empty());

    let undone = elevate(&lab.engine.undo().expect("it can be undone"));
    assert_eq!(
        (undone.items, undone.skipped, undone.problem_count),
        (4, 0, 0)
    );
    assert_eq!(prompts(), 2);
    assert_eq!(lab.everything(), before);
    let bin = lab.below(r"C:\$Recycle.Bin");
    assert!(bin.is_empty(), "no records are left: {bin:?}");
}

/// Windows' prompt can be answered with no.
#[test]
fn an_administrator_who_says_no_changes_nothing() {
    let lab = Lab::new(true);
    lab.file(r"C:\locked\a.txt", "a");
    let before = lab.everything();
    lab.crowd
        .refuses
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let job = lab.engine.start(Request::recycle([at(r"C:\locked\a.txt")]));
    let first = lab.asks(&job)[0].id;
    let yes = Answer::AsAdministrator(bex_platform::Owner::NONE);
    assert!(job.answer(first, yes));
    let questions = lab.asks(&job);
    assert_ne!(questions[0].id, first, "it is asked again");
    assert_eq!(lab.everything(), before);
    job.skip_problems();
    let outcome = lab.ends(&job);
    assert_eq!((outcome.items, outcome.skipped), (0, 1));
}

/// The same while undoing: one prompt, one question for everything again, and the bin still has it all.
#[test]
fn an_undo_that_the_administrator_refuses_can_be_finished_later() {
    use std::sync::atomic::Ordering::Relaxed;
    let lab = Lab::new(true);
    let names = ["a.txt", "b.txt", "c.txt", "d.txt"];
    for name in names {
        lab.file(&format!(r"{LOCKED}\{name}"), name);
    }
    let before = lab.everything();
    let answer = |job: &bex_ops::Job| {
        let questions = lab.asks(job);
        assert_eq!(questions.len(), names.len());
        let yes = Answer::AsAdministrator(bex_platform::Owner::NONE);
        let all = questions.iter().map(|asked| (asked.id, yes.clone()));
        assert_eq!(job.answer_many(all), names.len());
    };
    let items = names.map(|name| at(&format!(r"{LOCKED}\{name}")));
    let job = lab.engine.start(Request::recycle(items));
    answer(&job);
    lab.ends(&job);
    let deleted = lab.everything();
    assert!(lab.below(LOCKED).is_empty());

    lab.crowd.refuses.store(true, Relaxed);
    let undo = lab.engine.undo().expect("it can be undone");
    answer(&undo);
    lab.asks(&undo);
    assert_eq!(lab.crowd.prompts.load(Relaxed), 2, "one for each answer");
    assert_eq!(lab.everything(), deleted);

    lab.crowd.refuses.store(false, Relaxed);
    answer(&undo);
    let outcome = lab.ends(&undo);
    assert_eq!((outcome.items, outcome.skipped), (names.len() as u64, 0));
    assert_eq!(lab.everything(), before);
}

/// The question for an administrator can be open for an hour as well, and somebody saves the file meanwhile.
#[test]
fn an_administrator_replaces_only_the_file_that_was_shown() {
    let lab = Lab::new(true);
    let names = ["a.txt", "b.txt"];
    for name in names {
        lab.dated(&format!(r"C:\in\{name}"), "new", 20);
        lab.dated(&format!(r"{LOCKED}\{name}"), "old", 10);
    }
    let items = names.map(|name| at(&format!(r"C:\in\{name}")));
    let job = lab.engine.start(Request::copy(items, at(LOCKED)));
    let table = lab.asks(&job).into_iter().map(|q| (q.id, Answer::Replace));
    job.answer_table(table, OnConflict::Replace);
    let questions = lab.asks(&job);
    let kinds: Vec<_> = questions.iter().map(|q| problem(q).kind).collect();
    assert_eq!(kinds, [ProblemKind::NoPermission; 2]);

    lab.dated(r"C:\locked\a.txt", "saved just now", 30);
    let yes = Answer::AsAdministrator(bex_platform::Owner::NONE);
    job.answer_many(questions.iter().map(|q| (q.id, yes.clone())));
    let again = lab.asks(&job);
    assert_eq!(again.len(), 1);
    assert_eq!(conflict(&again[0]).old.size, 14);
    assert_eq!(lab.text(r"C:\locked\a.txt").unwrap(), "saved just now");
    assert_eq!(lab.text(r"C:\locked\b.txt").unwrap(), "new");
    job.answer(again[0].id, Answer::Skip);
    assert_eq!(lab.ends(&job).skipped, 1);
}

/// The question names what is locked. Windows only says that it was refused.
#[test]
fn what_the_administrator_is_needed_for() {
    let locked = |request: Request, lock: &dyn Fn(&bex_core::testing::MemBackend)| {
        let lab = Lab::new(true);
        lab.file(r"C:\in\a.txt", "x");
        lab.file(r"C:\locked\b.txt", "x");
        lock(&lab.disk);
        let job = lab.engine.start(request);
        let questions = lab.asks(&job);
        let problem = problem(&questions[0]);
        assert_eq!(problem.kind, ProblemKind::NoPermission);
        assert!(problem.can_elevate);
        problem.error.location().cloned().unwrap()
    };
    let denied = ErrorKind::AccessDenied;
    let (free, taken) = (r"C:\in\a.txt", r"C:\locked\b.txt");
    let copy = || Request::copy([at(free)], at(r"D:\out"));
    let move_to = |item| Request::move_to([at(item)], at(r"C:\out"));

    let there = locked(copy(), &|disk| {
        disk.refuse(&at(r"D:\out\a.txt"), Some(denied))
    });
    assert_eq!(there, at(r"D:\out"));
    let unreadable = locked(copy(), &|disk| {
        for nth in [1, 2] {
            disk.fail(Op::OpenRead, nth, denied);
        }
    });
    assert_eq!(unreadable, at(free));
    let there = locked(move_to(free), &|disk| {
        disk.refuse(&at(r"C:\out\a.txt"), Some(denied));
    });
    assert_eq!(there, at(r"C:\out"));
    let stuck = locked(move_to(taken), &|disk| disk.fail(Op::Rename, 1, denied));
    assert_eq!(stuck, at(taken));
    let new = Request::new_folder(at(r"C:\out"), "New".into());
    let there = locked(new, &|disk| disk.refuse(&at(r"C:\out\New"), Some(denied)));
    assert_eq!(there, at(r"C:\out"));
}

/// Nobody on this PC can allow anything on a server, so nobody is asked for an administrator there.
#[test]
fn what_a_server_refuses() {
    let denied = ErrorKind::AccessDenied;
    let ask = |request: Request, lock: &str| {
        let lab = Lab::new(true);
        lab.file(r"C:\in\a.txt", "x");
        lab.file(r"\\files\team\out\old.txt", "x");
        lab.disk.refuse(&at(lock), Some(denied));
        let job = lab.engine.start(request);
        let problem = problem(&lab.asks(&job)[0]).clone();
        assert_eq!(problem.kind, ProblemKind::NoPermission);
        (problem.can_elevate, problem.on_server, problem.error)
    };
    let out = r"\\files\team\out";
    let copy = Request::copy([at(r"C:\in\a.txt")], at(out));
    let (can_elevate, on_server, error) = ask(copy, r"\\files\team\out\a.txt");
    assert_eq!((can_elevate, on_server), (false, true));
    assert_eq!(error.location(), Some(&at(out)));
    let new = Request::new_folder(at(out), "New".into());
    let (can_elevate, on_server, _) = ask(new, r"\\files\team\out\New");
    assert_eq!((can_elevate, on_server), (false, true));
}

/// A folder on a server that only takes files: what is there can't be replaced, but another one can go beside it.
#[test]
fn a_server_that_lets_nothing_be_replaced() {
    let lab = Lab::new(true);
    let there = |name: &str| at(&format!(r"{ONLY_TAKES}\{name}"));
    lab.dated(r"C:\in\a.txt", "new", 20);
    lab.dated(&there("a.txt").to_string(), "old", 10);
    let request = Request::copy([at(r"C:\in\a.txt")], at(ONLY_TAKES));
    let job = lab.engine.start(request.on_conflict(OnConflict::Replace));
    let questions = lab.asks(&job);
    let problem = problem(&questions[0]);
    assert_eq!(problem.kind, ProblemKind::MayNotReplace);
    assert!(!problem.can_elevate);
    assert_eq!(problem.error.location(), Some(&there("a.txt")));
    assert!(job.answer(questions[0].id, Answer::KeepBoth));
    assert_eq!(lab.ends(&job).items, 1);
    assert_eq!(lab.text(&there("a.txt").to_string()).unwrap(), "old");
    assert_eq!(lab.text(&there("a (2).txt").to_string()).unwrap(), "new");
}

/// A folder on a server that takes nothing: "Keep both" couldn't work there either.
#[test]
fn a_server_that_takes_nothing() {
    let lab = Lab::new(true);
    lab.dated(r"C:\in\a.txt", "new", 20);
    lab.dated(&format!(r"{ONLY_SHOWS}\a.txt"), "old", 10);
    let request = Request::copy([at(r"C:\in\a.txt")], at(ONLY_SHOWS));
    let job = lab.engine.start(request.on_conflict(OnConflict::Replace));
    let questions = lab.asks(&job);
    let problem = problem(&questions[0]);
    assert_eq!(problem.kind, ProblemKind::NoPermission);
    assert!(problem.on_server && !problem.can_elevate);
    assert_eq!(problem.error.location(), Some(&at(ONLY_SHOWS)));
}

/// Windows can't be asked to go on in the middle of a folder, so that must not be offered.
#[test]
fn a_folder_that_cannot_be_read() {
    let lab = Lab::new(true);
    lab.file(r"C:\in\a.txt", "x");
    lab.disk
        .refuse(&at(r"C:\in\"), Some(ErrorKind::AccessDenied));
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
    let questions = lab.asks(&job);
    let problem = problem(&questions[0]);
    assert_eq!(
        (problem.kind, problem.can_elevate),
        (ProblemKind::NoPermission, false)
    );
}

#[test]
fn an_item_is_never_replaced_by_itself() {
    // `X:` leads to `C:`, as with `subst`. Replacing and then deleting the source would lose the file.
    let lab = Lab::new(true);
    lab.file(r"C:\in\a.txt", "precious");
    lab.file(r"X:\in\a.txt", "precious");
    let request =
        Request::move_to([at(r"X:\in\a.txt")], at(r"C:\in")).on_conflict(OnConflict::Replace);
    let job = lab.engine.start(request);
    let questions = lab.asks(&job);
    assert_eq!(problem(&questions[0]).kind, ProblemKind::IntoItself);
    job.skip_problems();
    lab.ends(&job);
    assert_eq!(lab.text(r"C:\in\a.txt").unwrap(), "precious");
    assert_eq!(lab.text(r"X:\in\a.txt").unwrap(), "precious");
}

/// `C:\in\team` shared as the drive `S:`. Windows can't look above the top of a share, so nothing tells beforehand
/// that a folder on it is inside `C:\in`.
struct Share(MemBackend);

fn behind(at_: &Location) -> Location {
    let text = at_.to_string();
    text.strip_prefix(r"S:\")
        .map_or(at_.clone(), |rest| at(&format!(r"C:\in\team\{rest}")))
}

impl Backend for Share {
    fn caps(&self) -> Caps {
        self.0.caps()
    }
    fn volume(&self, at: &Location) -> VolumeKey {
        self.0.volume(at)
    }
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.0.list(&behind(at), cancel, sink)
    }
    fn stat(&self, at: &Location) -> Result<Entry> {
        self.0.stat(&behind(at))
    }
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        self.0.open_read(&behind(at), range)
    }
    fn open_write(&self, at: &Location, options: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.0.open_write(&behind(at), options)
    }
    fn create_dir(&self, at: &Location) -> Result<()> {
        self.0.create_dir(&behind(at))
    }
    fn delete(&self, at: &Location) -> Result<()> {
        self.0.delete(&behind(at))
    }
    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        each: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        let items: Vec<_> = items.iter().map(behind).collect();
        self.0.delete_many(&items, cancel, each)
    }
}

struct ShareFast(MemFast);

impl FastOps for ShareFast {
    fn is_same(&self, a: &LocalPath, b: &LocalPath) -> Result<bool> {
        let behind = |path: &LocalPath| behind(&Location::Local(path.clone()));
        Ok(behind(a).is_same(&behind(b)))
    }
    fn is_inside(&self, _: &LocalPath, _: &LocalPath) -> Result<bool> {
        Ok(false)
    }
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        self.0.rename(from, to, replace)
    }
    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        self.0.copy(from, to, replace, job, progress)
    }
    fn delete(&self, path: &LocalPath) -> Result<()> {
        self.0.delete(path)
    }
    fn is_link(&self, path: &LocalPath) -> Result<bool> {
        self.0.is_link(path)
    }
}

#[test]
fn a_copy_never_goes_into_itself_through_a_share() {
    for merge in [false, true] {
        let lab = Lab::with(false, |setup| {
            let disk = MemBackend::new();
            for (path, text) in [(r"C:\in\a.txt", "a"), (r"C:\in\team\b.txt", "b")] {
                disk.add_file(&at(path), text);
            }
            if merge {
                disk.add_file(&at(r"C:\in\team\in\old.txt"), "old");
            }
            setup.fast_ops = Arc::new(ShareFast(MemFast(disk.clone(), Arc::default())));
            let disk = Arc::new(Share(disk));
            let scheme = Scheme::Local;
            setup
                .backends
                .register(scheme, move |_, _| Ok(disk.clone()));
        });
        let job = lab.engine.start(Request::copy([at(r"C:\in")], at(r"S:\")));
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert_eq!(problem(&questions[0]).kind, ProblemKind::IntoItself);
        assert_eq!(problem(&questions[0]).at, at(r"C:\in\team\in"));
        job.skip_problems();
        let outcome = lab.ends(&job);
        assert_eq!(
            (outcome.items, outcome.skipped),
            (4, 1),
            "the rest is there"
        );
    }
}

#[test]
fn an_object_is_not_deleted_as_its_own_original() {
    // Two connections to one server. The copy has replaced the original: same content, same version, a new date.
    let lab = Lab::new(false);
    let place = |conn: &str| Location::S3 {
        conn: ConnId::new(conn),
        bucket: "bucket".into(),
        key: "a.txt".into(),
    };
    let day = |day: i64| Time::from_unix(day * 86_400, 0);
    let describe = |conn: &str, date: i64| {
        lab.cloud.edit(&place(conn), |entry| {
            entry.modified = day(date);
            entry.extra = Some(Arc::new(Extra {
                version: Some("same".into()),
                ..Extra::default()
            }));
        });
    };
    for one_server in [true, false] {
        for conn in ["work", "admin"] {
            lab.cloud.add_file(&place(conn), "precious");
            describe(conn, 1);
        }
        let copying = lab.cloud.stall(Op::CopyNative, 1);
        let to = place("admin").parent().unwrap();
        let request = Request::move_to([place("work")], to).on_conflict(OnConflict::Replace);
        let job = lab.engine.start(request.on_error(OnError::Skip));
        copying.wait();
        if one_server {
            lab.cloud
                .edit(&place("work"), |entry| entry.modified = day(9));
        }
        copying.release();
        let outcome = lab.ends(&job);
        let kinds: Vec<_> = outcome.problems.iter().map(|p| p.kind).collect();
        assert_eq!(
            lab.cloud.content(&place("work")).is_some(),
            one_server,
            "{kinds:?}"
        );
        assert_eq!(kinds == [ProblemKind::IntoItself], one_server);
    }
}

#[test]
fn pausing_and_resuming() {
    for real in BOTH {
        // One thread, or the others could finish the rest before the pause reaches them.
        let lab = Lab::with(real, |s| s.lanes = Some(Lanes { small: 1, large: 0 }));
        for n in 0..200 {
            lab.file(&format!(r"C:\in\{n}.txt"), "x");
        }
        let gate = lab.disk.stall(Op::Commit, 50);
        let job = lab
            .engine
            .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
        gate.wait();
        job.pause();
        gate.release();
        assert_eq!(job.status().phase, Phase::Paused);
        thread::sleep(Duration::from_millis(80));
        let then = (job.status().progress, job.status().active);
        thread::sleep(Duration::from_millis(80));
        assert_eq!((job.status().progress, job.status().active), then);
        assert!(then.0.items_done < 200);
        job.resume();
        assert_eq!(lab.ends(&job).items, 201);
    }
}

/// Every file is where it was, or complete where it goes. Nothing is half there, and nothing is lost.
fn nothing_is_lost(lab: &Lab, before: &[(String, Option<Vec<u8>>)], moved: bool, what: &str) {
    for (path, content) in before {
        let Some(content) = content else { continue };
        let copy = path.replace(r"C:\in", r"D:\out\in");
        let (here, there) = (lab.disk.content(&at(path)), lab.disk.content(&at(&copy)));
        if let Some(there) = &there {
            assert_eq!(there, content, "{what}: {copy} is incomplete");
        }
        assert!(
            here.is_some() || (moved && there.is_some()),
            "{what}: {path} is lost"
        );
    }
    let strange = lab
        .below(r"D:\out")
        .into_iter()
        .find(|p| p.contains("partial"));
    assert_eq!(strange, None, "{what}");
}

#[test]
fn cancelling_at_every_step() {
    const OPS: [Op; 9] = [
        Op::List,
        Op::Batch,
        Op::Stat,
        Op::OpenRead,
        Op::Read,
        Op::OpenWrite,
        Op::Write,
        Op::Commit,
        Op::Delete,
    ];
    for real in BOTH {
        for moved in [false, true] {
            for op in OPS {
                for nth in 1..=4 {
                    let lab = Lab::new(real);
                    lab.tree();
                    let before = lab.everything();
                    let gate = lab.disk.stall(op, nth);
                    let request = if moved {
                        Request::move_to([at(r"C:\in")], at(r"D:\out"))
                    } else {
                        Request::copy([at(r"C:\in")], at(r"D:\out"))
                    };
                    let job = lab.engine.start(request);
                    let what = format!("{op:?} {nth}, real {real}, moved {moved}");
                    // Some steps never happen that often.
                    let start = std::time::Instant::now();
                    let reached = loop {
                        if lab.disk.calls(op) >= nth {
                            break true;
                        }
                        if job.outcome().is_some() || start.elapsed() > LONG {
                            break false;
                        }
                        thread::yield_now();
                    };
                    job.cancel();
                    drop(gate);
                    let outcome = lab.ends(&job);
                    assert_eq!(outcome.cancelled, reached, "{what}");
                    nothing_is_lost(&lab, &before, moved, &what);
                    if reached && outcome.undo != Undoable::No {
                        let undone = lab.undo();
                        assert_eq!(undone.problem_count, 0, "{what}: {undone:?}");
                        assert_eq!(lab.everything(), before, "{what}: undone");
                    }
                }
            }
        }
    }
}

#[test]
fn failing_at_every_step() {
    for real in BOTH {
        for moved in [false, true] {
            for op in [
                Op::List,
                Op::Batch,
                Op::Stat,
                Op::OpenRead,
                Op::OpenWrite,
                Op::Write,
                Op::Commit,
                Op::CreateDir,
                Op::Delete,
            ] {
                for nth in 1..=4 {
                    for error in [
                        ErrorKind::Other,
                        ErrorKind::NoSpace,
                        ErrorKind::AccessDenied,
                    ] {
                        let lab = Lab::new(real);
                        lab.tree();
                        let before = lab.everything();
                        lab.disk.fail(op, nth, error);
                        let request = if moved {
                            Request::move_to([at(r"C:\in")], at(r"D:\out"))
                        } else {
                            Request::copy([at(r"C:\in")], at(r"D:\out"))
                        };
                        let what = format!("{op:?} {nth} {error:?}, real {real}, moved {moved}");
                        let outcome = lab.run(request.on_error(OnError::Skip));
                        nothing_is_lost(&lab, &before, moved, &what);
                        let failed = lab.disk.calls(op) >= nth;
                        // Setting a date and asking whether something is a link may fail without anybody caring.
                        if failed && op != Op::Stat {
                            assert!(outcome.problem_count > 0, "{what}: {outcome:?}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn jobs_on_one_disk_wait_for_each_other() {
    let lab = Lab::new(true);
    lab.tree();
    lab.file(r"E:\e\big.bin", "e");
    lab.disk.add_dir(&at(r"F:\"));
    let gate = lab.disk.stall(Op::Commit, 1);
    let copy = |from: &str, to: &str| lab.engine.start(Request::copy([at(from)], at(to)));
    let first = copy(r"C:\in", r"D:\out");
    gate.wait();
    let second = copy(r"C:\in\sub", r"D:\out");
    let third = copy(r"C:\in\other", r"C:\out");
    let elsewhere = copy(r"E:\e", r"F:\");
    lab.ends(&elsewhere);
    let waits_for = |job: &Job| match job.status().phase {
        Phase::Waiting { behind, .. } => Some(behind),
        _ => None,
    };
    while waits_for(&second).is_none() || waits_for(&third).is_none() {
        thread::yield_now();
    }
    assert_eq!(waits_for(&second), Some(first.id()));
    assert_eq!(
        second.status().active,
        second.status().active,
        "the clock stands"
    );
    // What copies nothing doesn't wait.
    lab.file(r"C:\apart\a.txt", "a");
    lab.run(Request::rename(at(r"C:\apart\a.txt"), "b.txt".into()));
    lab.run(Request::recycle([at(r"C:\apart\b.txt")]));
    // Small files, as the UI pastes them from a listing it knows.
    let small = Source::new(at(r"C:\in\sub\b.txt"), entry(&lab, r"C:\in\sub\b.txt"));
    lab.run(Request::copy([small], at(r"D:\out")));

    third.start_now();
    lab.ends(&third);
    second.pause();
    gate.release();
    lab.ends(&first);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(second.status().phase, Phase::Paused);
    second.resume();
    lab.ends(&second);
    assert_eq!(lab.engine.overview().jobs, 0);
}

#[test]
fn a_question_lets_the_next_job_through() {
    let (lab, first) = conflicts(true);
    lab.asks(&first);
    lab.tree();
    let second = lab
        .engine
        .start(Request::copy([at(r"C:\in\sub")], at(r"D:\out")));
    lab.ends(&second);
    assert_eq!(first.status().phase, Phase::NeedsAnswer);
    let overview = lab.engine.overview();
    assert_eq!((overview.jobs, overview.asking), (1, 1));
    first.answer_conflicts(OnConflict::Skip);
    lab.ends(&first);
}

#[test]
fn cancelling_what_waits_and_what_asks() {
    let (lab, asking) = conflicts(true);
    lab.asks(&asking);
    let gate = lab.disk.stall(Op::Commit, 1);
    let first = lab
        .engine
        .start(Request::copy([at(r"C:\in")], at(r"C:\out")));
    gate.wait();
    let waiting = lab
        .engine
        .start(Request::copy([at(r"C:\in")], at(r"C:\out")));
    while !matches!(waiting.status().phase, Phase::Waiting { .. }) {
        thread::yield_now();
    }
    waiting.cancel();
    assert!(lab.ends(&waiting).cancelled);
    assert_eq!(first.status().phase, Phase::Running);
    first.pause();
    lab.engine.cancel_all();
    drop(gate);
    assert!(lab.ends(&first).cancelled && lab.ends(&asking).cancelled);
    assert!(lab.engine.wait_idle(LONG));
    let ids: Vec<_> = lab.engine.jobs().iter().map(Job::id).collect();
    assert_eq!(ids, [waiting.id(), first.id(), asking.id()], "newest first");
    ids.iter().for_each(|id| lab.engine.dismiss(*id));
    assert!(lab.engine.jobs().is_empty());
}

#[test]
fn news_comes_without_polling() {
    let lab = Lab::new(true);
    let (tell, told) = std::sync::mpsc::channel();
    let tell = std::sync::Mutex::new(tell);
    lab.engine.on_change(move |job| {
        let phase = job.status().phase;
        let _ = tell.lock().unwrap().send(phase);
    });
    lab.file(r"C:\a.txt", "1");
    lab.file(r"D:\out\a.txt", "2");
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\a.txt")], at(r"D:\out")));
    let next = |wanted: Phase| while told.recv_timeout(LONG).unwrap() != wanted {};
    next(Phase::NeedsAnswer);
    job.answer_conflicts(OnConflict::Skip);
    next(Phase::Finished);
}
