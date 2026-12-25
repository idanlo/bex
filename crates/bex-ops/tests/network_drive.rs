//! Many small files on network drives: sixteen at once, from different folders, so they don't end in the order of the
//! list. Nothing that is said, asked, counted or undone may depend on that order.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use bex_core::{
    error::{Error, ErrorKind},
    testing::at,
};
use bex_ops::*;
use lab::*;

const TAKES: Duration = Duration::from_millis(2);
const FOLDERS: usize = 25;
const FILES: usize = 8;

fn file(folder: usize, file: usize) -> String {
    format!(r"folder {folder:02}\{file}.txt")
}

fn names() -> impl Iterator<Item = String> {
    (0..FOLDERS).flat_map(|folder| (0..FILES).map(move |n| file(folder, n)))
}

/// `C:\in` with folders full of small files, each with other content.
fn filled(lab: &Lab) {
    for name in names() {
        lab.file(&format!(r"C:\in\{name}"), &format!("this is {name}"));
    }
}

/// How many of the files are below a folder. Each of them has to be whole.
fn whole(lab: &Lab, below: &str) -> usize {
    let there = names().filter(|name| {
        let text = lab.text(&format!(r"{below}\{name}"));
        text.inspect(|text| assert_eq!(*text, format!("this is {name}")))
            .is_some()
    });
    there.count()
}

/// The order in which files arrive, by their folders.
fn arrivals(lab: &Lab) -> Arc<Mutex<Vec<String>>> {
    let order = Arc::<Mutex<Vec<String>>>::default();
    let seen = order.clone();
    *lab.crowd.after_copy.lock().unwrap() = Some(Box::new(move |to| {
        seen.lock().unwrap().push(to.parent().unwrap().to_string());
        Ok(())
    }));
    order
}

#[test]
fn sixteen_at_once_and_not_in_one_folder() {
    let lab = Lab::on_shares(TAKES);
    filled(&lab);
    let order = arrivals(&lab);
    let outcome = lab.run(Request::copy([at(r"C:\in")], at(r"D:\out")));
    let all = 1 + FOLDERS + FOLDERS * FILES;
    assert_eq!((outcome.items, outcome.problem_count), (all as u64, 0));
    assert_eq!(whole(&lab, r"D:\out\in"), FOLDERS * FILES);
    let (small, ..) = lab.crowd.most();
    // The first thread helps the sixteen.
    assert!((10..=17).contains(&small), "{small} at once");
    // In the order of the list, sixteen files that arrive together would be from two or three folders. On average,
    // because on a busy computer the threads can be ahead of the one that finds the folders.
    let order = order.lock().unwrap();
    let rows = order.as_chunks::<16>().0.iter().map(|row| {
        let folders: HashSet<_> = row.iter().collect();
        folders.len()
    });
    let (rows, folders) = (rows.len(), rows.sum::<usize>());
    assert!(folders >= 8 * rows, "{folders} folders in {rows} rows");
}

/// Sixteen that wait for each other in one folder of a server have all written down a file that they make much later.
/// The next start doesn't know those files by then, so what a forced end leaves of them would stay.
#[test]
fn few_add_to_the_same_folder() {
    let flat: &dyn Fn(&str, usize) -> String = &|_, n| format!(r"C:\in\{n}.txt");
    let many: &dyn Fn(&str, usize) -> String = &|_, n| format!(r"C:\{}\photos\{n}.txt", n % 10);
    let inside = vec![at(r"C:\in")];
    let chosen = (0..100).map(|n| at(&flat("", n))).collect();
    // They have one name and go into one folder.
    let merged = (0..10).map(|n| at(&format!(r"C:\{n}\photos"))).collect();
    for (what, name, items) in [
        ("a folder", flat, inside),
        ("chosen files", flat, chosen),
        ("folders of the same name", many, merged),
    ] {
        for fails_first in [false, true] {
            let lab = Lab::with_one_share(TAKES);
            (0..100).for_each(|n| lab.file(&name(what, n), &format!("this is {n}")));
            if fails_first {
                // All of them are tried again, and at about the same time.
                let mut failed = HashSet::new();
                *lab.crowd.after_copy.lock().unwrap() =
                    Some(Box::new(move |to| match failed.insert(to.to_string()) {
                        true => Err(Error::new(ErrorKind::InUse)),
                        false => Ok(()),
                    }));
            }
            let request = Request::copy(items.clone(), at(r"D:\out"));
            let outcome = lab.run(request.on_conflict(OnConflict::Replace));
            assert_eq!(outcome.problem_count, 0, "{what}");
            let files = lab.below(r"D:\out");
            assert_eq!(files.iter().filter(|n| n.ends_with(".txt")).count(), 100);
            let (small, ..) = lab.crowd.most();
            assert!((2..=4).contains(&small), "{what}, {fails_first}: {small}");
        }
    }
}

/// Nothing is written down on the server for these, and there it is no slower for being one folder.
#[test]
fn all_take_from_the_same_folder() {
    let lab = Lab::with_one_share(TAKES);
    (0..200).for_each(|n| lab.file(&format!(r"D:\in\{n}.txt"), "x"));
    let outcome = lab.run(Request::copy([at(r"D:\in")], at(r"C:\out")));
    assert_eq!((outcome.items, outcome.problem_count), (201, 0));
    let (small, ..) = lab.crowd.most();
    assert!((8..=17).contains(&small), "{small} at once");
}

#[test]
fn a_disk_of_this_pc_stays_as_it_was() {
    let lab = Lab::new(true);
    *lab.crowd.small_takes.lock().unwrap() = TAKES;
    filled(&lab);
    lab.run(Request::copy([at(r"C:\in")], at(r"D:\out")));
    let (small, ..) = lab.crowd.most();
    assert!(small <= 9, "{small} at once");
}

#[test]
fn files_that_were_chosen_and_a_few_folders() {
    let lab = Lab::on_shares(TAKES);
    let names: Vec<_> = (0..100).map(|n| format!("{n}.txt")).collect();
    for name in &names {
        lab.file(&format!(r"C:\in\{name}"), name);
    }
    filled(&lab);
    let chosen = names.iter().map(|name| at(&format!(r"C:\in\{name}")));
    let folders = (0..3).map(|n| at(&format!(r"C:\in\folder {n:02}")));
    let outcome = lab.run(Request::copy(chosen.chain(folders), at(r"D:\out")));
    assert_eq!(outcome.items as usize, 100 + 3 + 3 * FILES);
    // Whoever selects them afterwards gets them in the order they were chosen.
    let results: Vec<_> = outcome.results.iter().map(|to| to.to_string()).collect();
    let wanted = names.iter().map(|name| format!(r"D:\out\{name}"));
    let folders = (0..3).map(|n| format!(r"D:\out\folder {n:02}"));
    assert!(results.into_iter().eq(wanted.chain(folders)));
    assert_eq!(whole(&lab, r"D:\out"), 3 * FILES);
}

/// What "Stopped copying after n items" and "Undid copy of n items" are made of.
#[test]
fn stopped_in_the_middle_and_undone() {
    for moves in [false, true] {
        for after in [1, 20, 60, 150] {
            let lab = Lab::on_shares(TAKES);
            filled(&lab);
            let before = lab.everything();
            let request = match moves {
                true => Request::move_to([at(r"C:\in")], at(r"D:\out")),
                false => Request::copy([at(r"C:\in")], at(r"D:\out")),
            };
            let job = Arc::new(Mutex::new(None::<Job>));
            let mut arrived = 0;
            let stopped = job.clone();
            *lab.crowd.after_copy.lock().unwrap() = Some(Box::new(move |_| {
                arrived += 1;
                if arrived == after {
                    stopped.lock().unwrap().as_ref().unwrap().cancel();
                }
                Ok(())
            }));
            {
                let mut slot = job.lock().unwrap();
                *slot = Some(lab.engine.start(request));
            }
            let running = job.lock().unwrap().clone().unwrap();
            let outcome = lab.ends(&running);
            assert!(outcome.cancelled);
            let there = whole(&lab, r"D:\out\in");
            assert!(there >= after && there <= after + 17, "{there} of {after}");
            // Everything under its own name is whole and counted, and nothing else is there.
            let files = lab.below(r"D:\out");
            let files = files.iter().filter(|name| name.ends_with(".txt")).count();
            assert_eq!(files, there);
            // A folder counts as well, once everything in it is there.
            let is_full = |n: &usize| {
                (0..FILES).all(|f| lab.text(&format!(r"D:\out\in\{}", file(*n, f))).is_some())
            };
            let full = (0..FOLDERS).filter(is_full).count();
            let counted = outcome.items as usize;
            assert!(
                (there..=there + full).contains(&counted),
                "{counted} of {there} files and {full} folders"
            );
            let left = whole(&lab, r"C:\in");
            let wanted = FOLDERS * FILES - if moves { there } else { 0 };
            assert_eq!(left, wanted, "each file is in one place, or in both");
            *lab.crowd.after_copy.lock().unwrap() = None;
            assert_eq!(lab.undo().problem_count, 0);
            assert_eq!(lab.everything(), before, "moves {moves}, {after}");
        }
    }
}

#[test]
fn done_undone_and_done_again() {
    let lab = Lab::on_shares(Duration::from_micros(200));
    filled(&lab);
    let before = lab.everything();
    lab.run(Request::move_to([at(r"C:\in")], at(r"D:\out")));
    let after = lab.everything();
    assert_eq!(whole(&lab, r"D:\out\in"), FOLDERS * FILES);
    assert_eq!(lab.undo().problem_count, 0);
    assert_eq!(lab.everything(), before);
    assert_eq!(lab.redo().problem_count, 0);
    assert_eq!(lab.everything(), after);
}

#[test]
fn questions_from_many_folders() {
    for (rule, old_stays) in [(OnConflict::Replace, false), (OnConflict::Skip, true)] {
        let lab = Lab::on_shares(TAKES);
        filled(&lab);
        // Two names are taken in each folder.
        let taken = |n: usize| [file(n, 1), file(n, 6)];
        for name in (0..FOLDERS).flat_map(taken) {
            lab.dated(&format!(r"D:\out\in\{name}"), "old", 4);
        }
        let job = lab
            .engine
            .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 2 * FOLDERS, "each once");
        for question in &questions {
            let conflict = conflict(question);
            assert_eq!(conflict.from.file_name(), conflict.to.file_name());
            assert_eq!(conflict.old.size, 3);
        }
        // Everything else is there before anybody has answered.
        assert_eq!(job.status().progress.items_done as usize, 6 * FOLDERS);
        job.answer_conflicts(rule);
        let outcome = lab.ends(&job);
        let skipped = if old_stays { 2 * FOLDERS } else { 0 };
        assert_eq!(outcome.skipped as usize, skipped);
        for name in names() {
            let text = lab.text(&format!(r"D:\out\in\{name}")).unwrap();
            let is_taken = name.ends_with(r"\1.txt") || name.ends_with(r"\6.txt");
            let stays = is_taken && old_stays;
            let wanted = if stays {
                "old"
            } else {
                &format!("this is {name}")
            };
            assert_eq!(text, wanted, "{name}");
        }
    }
}

#[test]
fn a_full_disk_with_sixteen_at_once() {
    let lab = Lab::on_shares(TAKES);
    let name = |n: usize| format!(r"{:02}\{n:03}.bin", n / 8);
    for n in 0..200 {
        lab.file(&format!(r"C:\in\{}", name(n)), &"x".repeat(100));
    }
    lab.disk.set_capacity(20_000 + 7_050);
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
    let questions = lab.asks(&job);
    assert_eq!(questions.len(), 1, "one question for all of them");
    assert_eq!(problem(&questions[0]).kind, ProblemKind::DiskFull);
    let files = || {
        lab.below(r"D:\out\in")
            .iter()
            .filter(|n| n.ends_with("bin"))
            .count()
    };
    let there = files();
    // 70 fit. The disk in memory looks for room when a file is written and counts it when it is finished, so the last
    // place can go to several at once. Which is about the disk: none may be there that isn't finished.
    assert!((54..=70 + 16).contains(&there), "{there}");
    assert_eq!(job.status().progress.bytes_done as usize, there * 100);
    lab.disk.set_capacity(1_000_000);
    assert!(job.answer(questions[0].id, Answer::TryAgain));
    assert_eq!(lab.ends(&job).bytes, 20_000);
    assert_eq!(files(), 200);
}

/// Every file in one of the folders fails. The others don't wait for it, and nothing of it is lost.
#[test]
fn a_folder_that_fails() {
    for request in [Request::copy, Request::move_to] {
        let lab = Lab::on_shares(TAKES);
        filled(&lab);
        let bad = Arc::new(Mutex::new(true));
        let is_bad = bad.clone();
        *lab.crowd.after_copy.lock().unwrap() = Some(Box::new(move |to| {
            let is_it = *is_bad.lock().unwrap() && to.to_string().contains("folder 03");
            if is_it {
                Err(Error::new(ErrorKind::Other))
            } else {
                Ok(())
            }
        }));
        let request = request(vec![at(r"C:\in")], at(r"D:\out"));
        let job = lab.engine.start(request.on_conflict(OnConflict::Replace));
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), FILES);
        for question in &questions {
            assert!(problem(question).at.to_string().contains("folder 03"));
        }
        let done = job.status().progress.items_done as usize;
        assert!(done >= (FOLDERS - 1) * FILES, "the others are done");
        *bad.lock().unwrap() = false;
        job.retry_problems();
        let outcome = lab.ends(&job);
        assert_eq!(outcome.items as usize, 1 + FOLDERS + FOLDERS * FILES);
        assert_eq!(whole(&lab, r"D:\out\in"), FOLDERS * FILES);
    }
}

#[test]
fn deleting() {
    // At once, and with the question first, because a network drive has no bin.
    for asks in [false, true] {
        let lab = Lab::on_shares(TAKES);
        for name in names() {
            lab.file(&format!(r"D:\in\{name}"), "x");
        }
        lab.file(r"D:\other.txt", "stays");
        let outcome = match asks {
            false => lab.run(Request::delete([at(r"D:\in")])),
            true => {
                let job = lab.engine.start(Request::recycle([at(r"D:\in")]));
                let question = lab.asks(&job)[0].id;
                assert!(job.answer(question, Answer::DeletePermanently));
                lab.ends(&job)
            }
        };
        assert_eq!(outcome.problem_count, 0);
        assert!(lab.below(r"D:\in").is_empty());
        assert_eq!(lab.text(r"D:\other.txt").unwrap(), "stays");
    }
}
