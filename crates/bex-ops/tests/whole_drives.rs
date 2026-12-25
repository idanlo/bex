//! A whole drive, share or server is never deleted, moved or renamed, however it is written and whoever asks.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use std::sync::atomic::Ordering::Relaxed;

use bex_core::{
    error::ErrorKind,
    location::Location,
    path::LocalPath,
    testing::{Op, at},
};
use bex_ops::*;
use lab::*;

/// Every spelling of a root. A mapped letter and one made with `subst` are drives as well.
const ROOTS: [&str; 22] = [
    r"\\nas\team",
    r"\\nas\team\",
    r"\\NAS\Team",
    r"\\nas\team\\",
    r"//nas/team/",
    r"\\nas\team\.",
    r"\\nas\team\in\..",
    r"\\?\UNC\nas\team",
    r"\\?\UNC\nas\team\",
    r"\\?\unc\NAS\TEAM\",
    r"\\nas",
    r"\\nas\",
    r"\\?\UNC\nas",
    r"C:\",
    "C:",
    r"c:\",
    r"C:\in\..",
    r"\\?\C:\",
    r"\\?\c:",
    r"X:\",
    r"\\?\Volume{0d1e2f3a-0000-0000-0000-100000000000}\",
    r"\\?\volume{0d1e2f3a-0000-0000-0000-100000000000}",
];

fn root(text: &str) -> Location {
    Location::Local(LocalPath::parse(text).unwrap_or_else(|| panic!("{text} is a path")))
}

fn filled() -> Lab {
    let lab = Lab::new(true);
    for n in 0..3 {
        lab.file(&format!(r"C:\in\{n}.txt"), "c");
        lab.file(&format!(r"D:\{n}.txt"), "d");
    }
    lab
}

#[test]
fn every_road_to_every_root_is_refused_before_anything_is_touched() {
    let lab = filled();
    let before = lab.everything();
    let file = at(r"C:\in\0.txt");
    for text in ROOTS {
        assert!(is_whole_drive(&root(text)), "{text}");
        let away = root(r"D:\");
        let requests = [
            ("delete", Request::delete([root(text)])),
            ("recycle", Request::recycle([root(text)])),
            ("move", Request::move_to([root(text)], away.clone())),
            ("rename", Request::rename(root(text), "new".into())),
            // Not the file beside it either.
            ("both", Request::delete([file.clone(), root(text)])),
            ("both", Request::recycle([file.clone(), root(text)])),
            ("both", Request::move_to([file.clone(), root(text)], away)),
        ];
        for (what, request) in requests {
            for rule in [OnError::Ask, OnError::Skip] {
                let job = lab.engine.start(request.clone().on_error(rule));
                let outcome = lab.ends(&job); // without a question: nobody can say yes
                let kinds: Vec<_> = outcome.problems.iter().map(|p| p.kind).collect();
                assert_eq!(kinds, [ProblemKind::WholeDrive], "{what} {text}");
                assert_eq!(outcome.items, 0, "{what} {text}");
                assert!(!outcome.problems[0].can_elevate, "{what} {text}");
                assert_eq!(lab.everything(), before, "{what} {text}");
            }
        }
    }
    assert_eq!(lab.crowd.prompts.load(Relaxed), 0);
    assert!(lab.engine.next_undo().is_none(), "nothing was done");
}

#[test]
fn what_is_in_a_root_and_a_bucket() {
    for text in [r"\\nas\team\x", r"C:\x", r"\\?\UNC\nas\team\x", r"X:\x"] {
        assert!(!is_whole_drive(&root(text)), "{text}");
    }
    assert!(is_whole_drive(&at("s3://bucket")) && is_whole_drive(&at("s3://bucket/")));
    assert!(!is_whole_drive(&at("s3://bucket/x")) && !is_whole_drive(&at("s3://bucket/x/")));
    assert!(is_whole_drive(&Location::Home) && is_whole_drive(&Location::ThisPc));
}

#[test]
fn out_of_a_root_and_into_one_is_allowed() {
    let lab = filled();
    let outcome = lab.run(Request::copy([at(r"D:\0.txt")], at(r"C:\")));
    assert_eq!((outcome.items, outcome.problem_count), (1, 0));
    let outcome = lab.run(Request::move_to([at(r"C:\in\1.txt")], at(r"C:\")));
    assert_eq!((outcome.items, outcome.problem_count), (1, 0));
    assert!(lab.text(r"C:\1.txt").is_some() && lab.text(r"C:\in\1.txt").is_none());
    let outcome = lab.run(Request::delete([at(r"D:\2.txt")]));
    assert_eq!((outcome.items, outcome.problem_count), (1, 0));
}

/// A folder that a program is in: everything in it goes, and it stays. That is no "nothing happened".
#[test]
fn a_folder_that_stays_empty_says_so() {
    let lab = filled();
    // The files come first. The folder is tried four times.
    for nth in 4..=7 {
        lab.disk.fail(Op::Delete, nth, ErrorKind::InUse);
    }
    let request = Request::delete([at(r"C:\in")]).on_error(OnError::Skip);
    let outcome = lab.ends(&lab.engine.start(request));
    assert_eq!(lab.below(r"C:\in"), Vec::<String>::new());
    assert_eq!((outcome.items, outcome.problem_count), (3, 1));
    let problem = &outcome.problems[0];
    assert_eq!((problem.kind, problem.emptied), (ProblemKind::InUse, true));

    // Of one that was empty before, nothing was deleted.
    let lab = filled();
    lab.disk.add_dir(&at(r"C:\empty"));
    for nth in 1..=4 {
        lab.disk.fail(Op::Delete, nth, ErrorKind::InUse);
    }
    let request = Request::delete([at(r"C:\empty")]).on_error(OnError::Skip);
    let outcome = lab.ends(&lab.engine.start(request));
    assert_eq!((outcome.items, outcome.problems[0].emptied), (0, false));
}

/// A server has marked it, and it goes when somebody closes it. That is Bex's own delete, so it was not skipped.
#[test]
fn what_goes_later_was_not_skipped() {
    let lab = filled();
    lab.file(r"C:\x.going", "x");
    lab.file(r"C:\team\y.going", "y");
    lab.file(r"C:\team\z.txt", "z");
    lab.disk.add_dir(&at(r"C:\looked at.going"));
    let chosen = [r"C:\x.going", r"C:\team", r"C:\looked at.going"].map(at);
    for skips_all in [false, true] {
        let job = lab.engine.start(Request::delete(chosen.clone()));
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 3);
        for question in &questions {
            let problem = problem(question);
            assert_eq!(problem.kind, ProblemKind::BeingDeleted);
            assert!(problem.goes_later && !problem.can_elevate);
        }
        if skips_all {
            job.skip_problems();
        } else {
            job.answer_many(questions.iter().map(|q| (q.id, Answer::Skip)));
        }
        let mut outcome = lab.ends(&job);
        outcome.going.sort_by_key(ToString::to_string);
        let going = [r"C:\looked at.going", r"C:\team\y.going", r"C:\x.going"].map(at);
        assert_eq!(outcome.going, going);
        // The folder that one of them is in stays.
        assert_eq!((outcome.skipped, outcome.problem_count), (1, 0));
        assert_eq!(outcome.items, u64::from(!skips_all));
        assert!(!job.can_undo());
    }

    // To a copy it is a problem like any other: what is deleted there is somebody else's doing.
    let job = lab
        .engine
        .start(Request::move_to([at(r"C:\x.going")], at(r"D:\out")));
    let questions = lab.asks(&job);
    assert!(!problem(&questions[0]).goes_later);
    job.answer(questions[0].id, Answer::Skip);
    let outcome = lab.ends(&job);
    assert_eq!((outcome.skipped, outcome.going.len()), (1, 0));
}
