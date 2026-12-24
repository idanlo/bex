//! Work that another engine does in a job: questions, undo and problems.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use bex_core::{
    entry::Entry,
    error::{Error, ErrorKind, Result},
    testing::at,
};
use bex_ops::*;
use bex_platform::Secret;
use lab::*;

type Answers = Arc<Mutex<Vec<Result<Vec<Answer>>>>>;

fn extract(lab: &Lab, work: impl FnOnce(&External) -> Result<()> + Send + 'static) -> Job {
    let (what, to) = (vec![at(r"C:\a.zip")], Some(at(r"C:\out")));
    lab.engine.run(JobKind::Extract, what, to, work)
}

/// A job that asks for each of these, one call after the other.
fn asking(lab: &Lab, calls: Vec<Vec<Ask>>) -> (Job, Answers) {
    let answers = Answers::default();
    let kept = answers.clone();
    let job = extract(lab, move |job| {
        for asks in calls {
            let answer = job.ask(asks);
            let is_over = answer.is_err();
            kept.lock().unwrap().push(answer);
            if is_over {
                break;
            }
        }
        Ok(())
    });
    (job, answers)
}

fn password(wrong: bool) -> Ask {
    let at = at(r"C:\a.zip");
    Ask::Password { at, wrong }
}

fn meets(name: &str, new: i64, old: i64) -> Ask {
    let file = |day: i64| Entry {
        modified: bex_core::entry::Time::from_unix(day * 86_400, 0),
        ..Entry::file(name, 5)
    };
    Ask::Conflict(Conflict {
        from: at(r"C:\a.zip"),
        to: at(&format!(r"C:\out\{name}")),
        new: file(new),
        old: file(old),
        from_this_job: false,
    })
}

#[test]
fn asks_and_waits() {
    let lab = Lab::new(true);
    let large = Ask::Large {
        at: at(r"C:\a.zip"),
        unpacked: 1 << 40,
        packed: 1 << 10,
    };
    let (job, answers) = asking(
        &lab,
        vec![vec![password(false)], vec![password(true), large]],
    );
    let first = lab.asks(&job);
    assert!(matches!(first[0].ask, Ask::Password { wrong: false, .. }));
    let secret = |text: &str| Answer::Password(Secret::new(text));
    for wrong in [Answer::GoOn, Answer::Replace, Answer::TryAgain] {
        assert!(!job.answer(first[0].id, wrong));
    }
    // Waiting for a person is not working.
    let before = job.status().active;
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(job.status().active, before);
    assert!(job.answer(first[0].id, secret("one")));
    let second = loop {
        let questions = lab.asks(&job);
        if questions.len() == 2 {
            break questions;
        }
    };
    assert!(!job.answer(second[1].id, secret("no")));
    assert!(job.answer(second[1].id, Answer::GoOn));
    assert_eq!(answers.lock().unwrap().len(), 1, "one answer is still open");
    assert!(job.answer(second[0].id, Answer::Skip));
    lab.ends(&job);
    let expected = [
        Ok(vec![secret("one")]),
        Ok(vec![Answer::Skip, Answer::GoOn]),
    ];
    assert_eq!(*answers.lock().unwrap(), expected);
}

#[test]
fn a_cancel_ends_the_wait() {
    for _ in 0..50 {
        let lab = Lab::new(true);
        let (job, answers) = asking(&lab, vec![vec![password(false)]]);
        job.cancel(); // before, while or after it begins to wait
        assert!(lab.ends(&job).cancelled);
        let answers = answers.lock().unwrap();
        assert!(
            answers
                .iter()
                .all(|a| a.as_ref().is_err_and(Error::is_cancelled))
        );
    }
}

#[test]
fn an_answer_for_all_counts_for_later_ones() {
    let lab = Lab::new(true);
    let (job, answers) = asking(
        &lab,
        vec![
            vec![meets("a", 20, 10), meets("b", 5, 10)],
            vec![meets("c", 20, 10), meets("d", 5, 10), password(false)],
        ],
    );
    let first = lab.asks(&job);
    assert_eq!(first.len(), 2);
    // The engine doesn't know the item, so it can't give it a name.
    assert!(!job.answer(first[0].id, Answer::Rename("x".into())));
    job.answer_conflicts(OnConflict::ReplaceOlder);
    let rest = loop {
        let questions = lab.asks(&job);
        if answers.lock().unwrap().len() == 1 {
            break questions;
        }
    };
    assert!(matches!(
        rest[..],
        [Question {
            ask: Ask::Password { .. },
            ..
        }]
    ));
    job.answer(rest[0].id, Answer::Skip);
    lab.ends(&job);
    let by_date = [Answer::Replace, Answer::Skip];
    let answers = answers.lock().unwrap();
    assert_eq!(answers[0].as_ref().unwrap(), &by_date);
    assert_eq!(answers[1].as_ref().unwrap()[..2], by_date);
}

#[test]
fn what_was_skipped_is_not_done() {
    let lab = Lab::new(true);
    let job = extract(&lab, |job| {
        job.ctl().stats.add_total(1, 0);
        job.ctl().stats.add_items(1);
        job.skipped(3);
        Ok(())
    });
    let outcome = lab.ends(&job);
    assert_eq!((outcome.items, outcome.skipped), (1, 3));
    assert_eq!(outcome.problem_count, 0);
    assert_eq!(job.status().progress.items_total, 4);
}

/// What a person has put into an extracted folder must not go to the bin with it.
#[test]
fn a_new_folder_is_undone_only_as_it_was() {
    for change in [
        None,
        Some(r"C:\out\photos\deep\mine.txt"),
        Some(r"C:\out\photos\mine.txt"),
    ] {
        let lab = Lab::new(true);
        let disk = lab.disk.clone();
        let job = extract(&lab, move |job| {
            disk.add_file(&at(r"C:\out\photos\1.jpg"), "1");
            disk.add_file(&at(r"C:\out\photos\deep\2.jpg"), "2");
            job.made(&at(r"C:\out\photos"), &Entry::folder("photos"));
            Ok(())
        });
        assert_eq!(lab.ends(&job).undo, Undoable::Yes);
        if let Some(path) = change {
            lab.file(path, "work of an hour");
        }
        let undone = lab.undo();
        assert_eq!(undone.problem_count, usize::from(change.is_some()));
        let left = lab.below(r"C:\out").len();
        assert_eq!(left, if change.is_some() { 5 } else { 0 });
        if change.is_none() {
            lab.redo();
            assert_eq!(lab.below(r"C:\out").len(), 4);
            lab.undo();
            assert!(lab.below(r"C:\out").is_empty());
        }
    }
}

#[test]
fn problems_say_what_they_are() {
    let lab = Lab::new(true);
    let job = extract(&lab, |job| {
        job.problem(&at(r"C:\out\a"), ErrorKind::AccessDenied.into());
        job.problem(&at(r"C:\out\b"), Error::other("odd"));
        Err(ErrorKind::NoSpace.into())
    });
    let outcome = lab.ends(&job);
    let kinds: Vec<_> = outcome.problems.iter().map(|p| p.kind).collect();
    use ProblemKind::*;
    assert_eq!(kinds, [NoPermission, Other, DiskFull]);
}
