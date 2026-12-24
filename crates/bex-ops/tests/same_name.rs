//! Files that want a name which is taken: by another item of the same job, by what an interrupted attempt has left, or by
//! something that has come since the person was asked.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use bex_core::{
    backend::Backend as _,
    error::ErrorKind,
    location::Location,
    testing::{Op, at},
};
use bex_ops::*;
use lab::*;

const RULES: [OnConflict; 5] = [
    OnConflict::Ask,
    OnConflict::Replace,
    OnConflict::Skip,
    OnConflict::KeepBoth,
    OnConflict::ReplaceOlder,
];

fn texts(lab: &Lab, folder: &str) -> Vec<(String, String)> {
    lab.below(folder)
        .into_iter()
        .filter_map(|name| Some((name.clone(), lab.text(&format!(r"{folder}\{name}"))?)))
        .collect()
}

/// The last byte has arrived, and then the connection breaks. What is there is ours, not somebody's newer file.
#[test]
fn a_lost_answer_leaves_one_complete_file() {
    let places = [
        (r"C:\in", r"D:\out"),
        (r"C:\in", r"C:\out"),
        (r"C:\in", "s3://bucket/x/"),
        ("s3://bucket/in/", r"D:\out"),
    ];
    // At the same time, because the engine waits a second before it tries again.
    std::thread::scope(|scope| {
        for rule in RULES {
            for (from, to) in places {
                scope.spawn(move || {
                    for moves in [true, false] {
                        one_loses_its_answer(from, to, moves, rule);
                    }
                });
            }
        }
    });
}

fn one_loses_its_answer(from: &str, to: &str, moves: bool, rule: OnConflict) {
    let lab = Lab::new(true);
    let from_cloud = from.starts_with('s');
    let (there, separator) = match from_cloud {
        true => (&lab.cloud, ""),
        false => (&lab.disk, r"\"),
    };
    for (name, content) in [("a.txt", "a".repeat(3000)), ("b.txt", "b".into())] {
        there.add_file(&at(&format!("{from}{separator}{name}")), content);
    }
    lab.crowd.loses_the_answer("a.txt");
    let request = if moves {
        Request::move_to([at(from)], at(to))
    } else {
        Request::copy([at(from)], at(to))
    };
    let outcome = lab.run(request.on_conflict(rule));
    let what = format!("{rule:?} {from} {to}, moves {moves}: {outcome:?}");
    assert_eq!((outcome.problem_count, outcome.skipped), (0, 0), "{what}");
    let mut everything = lab.disk.tree();
    everything.extend(lab.cloud.tree());
    let count = |name| everything.iter().filter(|at| at.ends_with(name)).count();
    let expected = if moves { 1 } else { 2 };
    assert_eq!(
        (count("a.txt"), count("b.txt")),
        (expected, expected),
        "{what}"
    );
    assert_eq!(count("(2).txt"), 0, "{what}");
    if to.starts_with('D') {
        assert_eq!(outcome.undo != Undoable::No, !moves || !from_cloud);
    }
}

/// The connection breaks when the new file is there and still empty.
#[test]
fn a_connection_that_breaks_early_leaves_no_empty_file() {
    std::thread::scope(|scope| {
        for (rule, moves) in RULES.into_iter().flat_map(|r| [(r, true), (r, false)]) {
            scope.spawn(move || {
                let lab = Lab::new(true);
                lab.file(r"C:\in\a.txt", "content");
                *lab.crowd.breaks_at.lock().unwrap() = Some("a.txt");
                let items = [at(r"C:\in\a.txt")];
                let request = match moves {
                    true => Request::move_to(items, at(r"D:\out")),
                    false => Request::copy(items, at(r"D:\out")),
                };
                let outcome = lab.run(request.on_conflict(rule));
                let what = format!("{rule:?}, moves {moves}: {outcome:?}");
                assert_eq!((outcome.items, outcome.skipped), (1, 0), "{what}");
                let there = texts(&lab, r"D:\out");
                assert_eq!(there, [("a.txt".into(), "content".into())], "{what}");
            });
        }
    });
}

/// What Bex or the PC leaves behind when it stops in the middle of a copy.
#[test]
fn an_empty_file_is_not_kept_as_the_newer_one() {
    let lab = Lab::new(true);
    lab.dated(r"C:\in\a.txt", "content", 10);
    lab.dated(r"C:\in\b.txt", "older", 10);
    lab.dated(r"D:\out\a.txt", "", 20);
    lab.dated(r"D:\out\b.txt", "newer", 20);
    let request = || Request::copy([at(r"C:\in\a.txt"), at(r"C:\in\b.txt")], at(r"D:\out"));
    let job = lab.engine.start(request());
    for question in lab.asks(&job) {
        let Ask::Conflict(conflict) = &question.ask else {
            panic!("{question:?}");
        };
        let is_empty = conflict.old.size == 0;
        let expected = if is_empty {
            Answer::Replace
        } else {
            Answer::Skip
        };
        assert_eq!(conflict.suggested(), expected);
    }
    job.cancel();
    lab.ends(&job);
    let outcome = lab.run(request().on_conflict(OnConflict::ReplaceOlder));
    assert_eq!((outcome.items, outcome.skipped), (1, 1), "{outcome:?}");
    let there = texts(&lab, r"D:\out");
    assert_eq!(
        there,
        [
            ("a.txt".into(), "content".into()),
            ("b.txt".into(), "newer".into())
        ]
    );
}

/// Also when it was a file that the person wanted to have replaced.
#[test]
fn a_lost_answer_while_replacing() {
    let lab = Lab::new(true);
    lab.dated(r"C:\in\a.txt", "new content", 20);
    lab.dated(r"D:\out\a.txt", "old", 10);
    lab.crowd.loses_the_answer("a.txt");
    let job = lab
        .engine
        .start(Request::move_to([at(r"C:\in\a.txt")], at(r"D:\out")));
    let questions = lab.asks(&job);
    job.answer(questions[0].id, Answer::Replace);
    let outcome = lab.ends(&job);
    assert_eq!((outcome.items, outcome.undo), (1, Undoable::Partly));
    assert_eq!(lab.text(r"D:\out\a.txt").unwrap(), "new content");
    assert!(lab.below(r"C:\in").is_empty());
}

/// Two chosen files with one name, for example from a search. "Replace all" is about what was there before.
#[test]
fn two_items_with_one_name_are_both_kept() {
    for rule in RULES {
        for moves in [true, false] {
            for (target, old) in [
                (r"C:\out", None),
                (r"D:\out", None),
                (r"C:\out", Some("old")),
                (r"D:\out", Some("old")),
            ] {
                let lab = Lab::new(true);
                lab.dated(r"C:\one\a.txt", "one", 30);
                lab.dated(r"C:\two\A.txt", "two!", 20);
                if let Some(old) = old {
                    lab.dated(&format!(r"{target}\a.txt"), old, 10);
                }
                let before = lab.everything();
                let items = [at(r"C:\one\a.txt"), at(r"C:\two\A.txt")];
                let request = match moves {
                    true => Request::move_to(items, at(target)),
                    false => Request::copy(items, at(target)),
                };
                let job = lab.engine.start(request.on_conflict(rule));
                let what = format!("{rule:?} {target} {old:?}, moves {moves}");
                if rule == OnConflict::Ask {
                    let questions = lab.asks(&job);
                    assert_eq!(questions.len(), 1 + usize::from(old.is_some()), "{what}");
                    if old.is_none() {
                        let conflict = conflict(&questions[0]);
                        assert!(conflict.from_this_job, "{what}");
                        assert_eq!(conflict.suggested(), Answer::KeepBoth);
                    }
                    job.answer_conflicts(OnConflict::Replace);
                }
                let outcome = lab.ends(&job);
                let texts = texts(&lab, target);
                let has = |text: &str| texts.iter().any(|(_, is)| is == text);
                if rule == OnConflict::Skip {
                    let expected = if old.is_some() { 2 } else { 1 };
                    assert_eq!(outcome.skipped, expected, "{what}");
                    let stays = [r"C:\one\a.txt", r"C:\two\A.txt"];
                    let stays = stays.iter().filter(|at| lab.text(at).is_some()).count();
                    assert_eq!(stays as u64, if moves { expected } else { 2 }, "{what}");
                } else {
                    assert!(has("one") && has("two!"), "{what}: {texts:?}");
                    let keeps_old = rule == OnConflict::KeepBoth && old.is_some();
                    assert_eq!(texts.len(), 2 + usize::from(keeps_old), "{what}: {texts:?}");
                    assert_eq!(outcome.results.len(), 2);
                }
                if old.is_none() || rule == OnConflict::KeepBoth {
                    assert_eq!(outcome.undo, Undoable::Yes);
                    let undone = lab.undo();
                    assert_eq!(undone.problem_count, 0, "{what}: {undone:?}");
                    assert_eq!(lab.everything(), before, "{what}");
                }
            }
        }
    }
}

/// The person can still have it: the second one in place of the first. Then the first one is gone, and the rest goes back.
#[test]
fn one_of_two_replaces_the_other_if_the_person_says_so() {
    let lab = Lab::new(true);
    lab.dated(r"C:\one\a.txt", "one", 30);
    lab.dated(r"C:\two\a.txt", "two!", 20);
    lab.file(r"C:\two\b.txt", "b");
    let items = [r"C:\one\a.txt", r"C:\two\a.txt", r"C:\two\b.txt"].map(at);
    let job = lab.engine.start(Request::move_to(items, at(r"C:\out")));
    let questions = lab.asks(&job);
    let asked = conflict(&questions[0]);
    assert!(asked.from_this_job);
    job.answer(questions[0].id, Answer::Replace);
    let outcome = lab.ends(&job);
    assert_eq!(outcome.undo, Undoable::Partly);
    let (last, its_place) = match asked.new.size {
        3 => ("one", r"C:\one\a.txt"),
        _ => ("two!", r"C:\two\a.txt"),
    };
    assert_eq!(lab.text(r"C:\out\a.txt").unwrap(), last);
    assert_eq!(lab.undo().problem_count, 0);
    assert!(lab.below(r"C:\out").is_empty());
    assert_eq!(lab.text(its_place).unwrap(), last);
    assert_eq!(lab.text(r"C:\two\b.txt").unwrap(), "b");
}

/// In S3 `A` and `a` are two names.
#[test]
fn keys_that_differ_in_case() {
    for rule in [
        OnConflict::Replace,
        OnConflict::ReplaceOlder,
        OnConflict::KeepBoth,
    ] {
        let lab = Lab::new(true);
        for (key, content) in [("in/a.txt", "small"), ("in/A.txt", "LARGE"), ("in/b", "b")] {
            lab.cloud
                .add_file(&at(&format!("s3://bucket/{key}")), content);
        }
        let from = at("s3://bucket/in/");
        let outcome = lab.run(Request::move_to([from], at(r"D:\out")).on_conflict(rule));
        assert_eq!((outcome.problem_count, outcome.skipped), (0, 0));
        let mut texts: Vec<_> = texts(&lab, r"D:\out\in").into_iter().map(|t| t.1).collect();
        texts.sort();
        assert_eq!(texts, ["LARGE", "b", "small"], "{rule:?}");
    }
}

/// Two chosen folders with one name go into one, as in Explorer. What meets there is kept.
#[test]
fn two_folders_with_one_name() {
    for moves in [true, false] {
        for target in [r"C:\out", r"D:\out"] {
            let lab = Lab::new(true);
            for (path, content) in [
                (r"one\p\a.txt", "1a"),
                (r"one\p\sub\b.txt", "1b"),
                (r"two\p\a.txt", "2a!"),
                (r"two\p\sub\c.txt", "2c"),
                (r"two\p\new\d.txt", "2d"),
            ] {
                lab.file(&format!(r"C:\{path}"), content);
            }
            let before = lab.everything();
            let items = [at(r"C:\one\p"), at(r"C:\two\p")];
            let request = match moves {
                true => Request::move_to(items, at(target)),
                false => Request::copy(items, at(target)),
            };
            let outcome = lab.run(request.on_conflict(OnConflict::Replace));
            let what = format!("{target}, moves {moves}: {outcome:?}");
            assert_eq!((outcome.problem_count, outcome.skipped), (0, 0), "{what}");
            let mut found: Vec<_> = texts(&lab, target).into_iter().map(|t| t.1).collect();
            found.sort();
            assert_eq!(found, ["1a", "1b", "2a!", "2c", "2d"], "{what}");
            let after = lab.everything();
            let undone = lab.undo();
            assert_eq!(undone.problem_count, 0, "{what}: {undone:?}");
            assert_eq!(lab.everything(), before, "{what}");
            if !moves && target.starts_with('D') {
                continue; // no bin there, so nothing to bring back
            }
            // It may refuse when a file had to take another name, but it never does half of it.
            let redone = lab.redo();
            let expected = match redone.problem_count {
                0 => after,
                _ => before,
            };
            assert_eq!(lab.everything(), expected, "{what}: {redone:?}");
        }
    }
}

/// The dialog was open for an hour, and somebody has saved the file that was to be replaced.
#[test]
fn a_late_answer_is_not_about_a_newer_file() {
    type Say = fn(&Job, QuestionId);
    let one: Say = |job, id| assert!(job.answer(id, Answer::Replace));
    let older: Say = |job, id| assert!(job.answer(id, Answer::ReplaceOlder));
    let all: Say = |job, _| job.answer_conflicts(OnConflict::Replace);
    let all_older: Say = |job, _| job.answer_conflicts(OnConflict::ReplaceOlder);
    let table: Say = |job, id| job.answer_table([(id, Answer::Replace)], OnConflict::Replace);
    let answers = [
        ("one", one),
        ("older", older),
        ("all", all),
        ("all older", all_older),
        ("table", table),
    ];
    for (real, target) in [(true, r"C:\out"), (true, r"D:\out"), (false, r"D:\out")] {
        for (name, say) in answers {
            for moves in [true, false] {
                let what = format!("{name}, {target}, real {real}, moves {moves}");
                let lab = Lab::new(real);
                lab.dated(r"C:\in\a.txt", "new", 20);
                let old = format!(r"{target}\a.txt");
                lab.dated(&old, "old", 10);
                let job = start(&lab, moves, vec![at(r"C:\in\a.txt")], target);
                let first = lab.asks(&job);
                lab.dated(&old, "saved just now", 30);
                say(&job, first[0].id);
                let again = lab.asks(&job);
                assert_eq!(again.len(), 1, "{what}");
                let asked = conflict(&again[0]);
                assert_eq!((asked.age(), asked.old.size), (Age::Older, 14), "{what}");
                assert_eq!(asked.suggested(), Answer::Skip, "{what}");
                assert_eq!(lab.text(&old).unwrap(), "saved just now", "{what}");
                assert_eq!(lab.text(r"C:\in\a.txt").unwrap(), "new", "{what}");
                // Now they have seen it.
                say(&job, again[0].id);
                let outcome = lab.ends(&job);
                let skipped = name.contains("older");
                assert_eq!(outcome.skipped, u64::from(skipped), "{what}");
                let expected = if skipped { "saved just now" } else { "new" };
                assert_eq!(lab.text(&old).unwrap(), expected, "{what}");
                let stays = !moves || skipped;
                assert_eq!(lab.text(r"C:\in\a.txt").is_some(), stays, "{what}");
            }
        }
    }
}

fn start(lab: &Lab, moves: bool, items: Vec<Location>, target: &str) -> Job {
    lab.engine.start(match moves {
        true => Request::move_to(items, at(target)),
        false => Request::copy(items, at(target)),
    })
}

/// While the table is open, a file in it is changed, one is deleted, one is deleted and made again, and one appears that
/// wasn't in it. "Apply to all" is about what was in the table, and about what comes up later: the rest is asked again.
#[test]
fn apply_to_all_while_others_work_in_the_folder() {
    const FILES: usize = 40;
    let rules = [
        OnConflict::Replace,
        OnConflict::ReplaceOlder,
        OnConflict::KeepBoth,
        OnConflict::Skip,
    ];
    for rule in rules {
        for (target, moves) in [
            (r"C:\out", true),
            (r"C:\out", false),
            (r"D:\out", true),
            (r"D:\out", false),
        ] {
            let what = format!("{rule:?} {target}, moves {moves}");
            let lab = Lab::new(true);
            // The last one has a name of its own, but it can't be copied yet.
            for n in 0..=FILES {
                lab.dated(&format!(r"C:\in\{n}.txt"), &format!("new {n}"), 20);
                if n < FILES {
                    lab.dated(&format!(r"{target}\{n}.txt"), &format!("old {n}"), 10);
                }
            }
            let late = at(&format!(r"{target}\{FILES}.txt"));
            lab.disk.refuse(&late, Some(ErrorKind::Other));
            let items = (0..=FILES).map(|n| at(&format!(r"C:\in\{n}.txt")));
            let job = start(&lab, moves, items.collect(), target);
            let questions = lab.asks(&job);
            assert_eq!(questions.len(), FILES + 1, "{what}");
            let answer = match rule {
                OnConflict::KeepBoth => Answer::KeepBoth,
                OnConflict::Skip => Answer::Skip,
                _ => Answer::Replace, // all of them are older
            };
            let is_conflict = |q: &&Question| matches!(q.ask, Ask::Conflict(_));
            let table: Vec<_> = (questions.iter().filter(is_conflict))
                .map(|q| (q.id, answer.clone()))
                .collect();
            assert_eq!(table.len(), FILES, "{what}");

            let there = |n: usize| format!(r"{target}\{n}.txt");
            lab.dated(&there(1), "a colleague's work", 30);
            lab.disk.delete(&at(&there(2))).unwrap();
            lab.disk.delete(&at(&there(3))).unwrap();
            lab.dated(&there(3), "a colleague's new file", 30);
            // Another size, but not later: a file from elsewhere keeps its date.
            lab.dated(&there(4), "put there with its old date", 5);
            job.answer_table(table, rule);

            let replaces = matches!(rule, OnConflict::Replace | OnConflict::ReplaceOlder);
            let again = lab.asks(&job);
            let mut asked: Vec<_> = (again.iter().filter(is_conflict))
                .map(|q| (q.id, conflict(q)))
                .collect();
            asked.sort_by_key(|(_, conflict)| conflict.to.to_string());
            let names: Vec<_> = asked.iter().map(|(_, c)| c.to.to_string()).collect();
            let changed = [there(1), there(3), there(4)];
            assert_eq!(names, if replaces { &changed[..] } else { &[] }, "{what}");
            for (n, text) in [
                (1, "a colleague's work"),
                (3, "a colleague's new file"),
                (4, "put there with its old date"),
            ] {
                assert_eq!(lab.text(&there(n)).unwrap(), text, "{what}");
                if replaces {
                    let shown = asked.iter().find(|(_, c)| c.to.to_string() == there(n));
                    assert_eq!(shown.unwrap().1.old.size, text.len() as u64, "{what}");
                }
            }
            // The rule is still one for a file that nobody was asked about.
            lab.disk.refuse(&late, None);
            lab.dated(&there(FILES), "turned up later", 10);
            job.retry_problems();
            if replaces {
                assert_eq!(lab.asks(&job).len(), 3, "{what}");
                assert_eq!(lab.text(&there(FILES)).unwrap(), format!("new {FILES}"));
                job.answer_many(asked.iter().map(|(id, _)| (*id, Answer::Skip)));
            }
            let outcome = lab.ends(&job);
            assert_eq!(outcome.problem_count, 0, "{what}: {outcome:?}");
            let skipped = match rule {
                OnConflict::KeepBoth => 0,
                OnConflict::Skip => FILES as u64 + 1,
                _ => 3,
            };
            assert_eq!(outcome.skipped, skipped, "{what}");
            for n in (0..=FILES).filter(|n| ![1, 3, 4].contains(n)) {
                let (new, copy) = (format!("new {n}"), format!(r"{target}\{n} (2).txt"));
                let source = lab.text(&format!(r"C:\in\{n}.txt"));
                match rule {
                    OnConflict::KeepBoth => assert_eq!(lab.text(&copy).unwrap(), new, "{what}"),
                    OnConflict::Skip => assert_eq!(source.unwrap(), new, "{what}"),
                    _ => assert_eq!(lab.text(&there(n)).unwrap(), new, "{what} {n}"),
                }
            }
            for n in [1, 3, 4] {
                let source = lab.text(&format!(r"C:\in\{n}.txt"));
                let kept = rule == OnConflict::KeepBoth && moves;
                assert_eq!(source.is_none(), kept, "{what} {n}");
            }
        }
    }
}

/// Nothing has changed, so nothing is asked twice, however many there are.
#[test]
fn replace_all_asks_nothing_again() {
    for (moves, target) in [(true, r"C:\out"), (true, r"D:\out"), (false, r"D:\out")] {
        let lab = Lab::new(true);
        for n in 0..3000 {
            lab.dated(&format!(r"C:\in\{n}.txt"), "new", 20);
            lab.dated(&format!(r"{target}\{n}.txt"), "old!", 10);
        }
        let items = (0..3000).map(|n| at(&format!(r"C:\in\{n}.txt")));
        let job = start(&lab, moves, items.collect(), target);
        let questions = lab.asks(&job);
        assert_eq!(questions.len(), 3000);
        let table = questions.iter().map(|q| (q.id, Answer::Replace));
        job.answer_table(table, OnConflict::Replace);
        let outcome = lab.ends(&job);
        assert_eq!((outcome.items, outcome.skipped), (3000, 0));
    }
}

/// Another window has answered a part, and a file has changed: that question is open when somebody continues in a table
/// that was made before it. The table's rule doesn't answer what it didn't show.
#[test]
fn a_rule_does_not_answer_a_second_question_that_nobody_saw() {
    let lab = Lab::new(true);
    for name in ["a", "b"] {
        lab.dated(&format!(r"C:\in\{name}.txt"), "new", 20);
        lab.dated(&format!(r"D:\out\{name}.txt"), "old", 10);
    }
    let items = ["a", "b"].map(|name| at(&format!(r"C:\in\{name}.txt")));
    let job = start(&lab, false, items.to_vec(), r"D:\out");
    let questions = lab.asks(&job);
    let (a, b) = match conflict(&questions[0]).to.to_string().contains("a.txt") {
        true => (questions[0].id, questions[1].id),
        false => (questions[1].id, questions[0].id),
    };
    lab.dated(r"D:\out\a.txt", "saved just now", 30);
    assert!(job.answer(a, Answer::Replace));
    assert_eq!(lab.asks(&job).len(), 2);
    job.answer_table([(b, Answer::Replace)], OnConflict::Replace);
    let left = lab.asks(&job);
    assert_eq!(left.len(), 1);
    assert_eq!(conflict(&left[0]).old.size, 14);
    assert_eq!(lab.text(r"D:\out\a.txt").unwrap(), "saved just now");
    assert_eq!(lab.text(r"D:\out\b.txt").unwrap(), "new");
    // In a table of its own it is answered like any other.
    job.answer_table([(left[0].id, Answer::Replace)], OnConflict::Replace);
    lab.ends(&job);
    assert_eq!(lab.text(r"D:\out\a.txt").unwrap(), "new");
}

/// Windows renames a file to itself without a word. That is not a move, and there is nothing to undo.
#[test]
fn cut_and_pasted_into_the_same_folder_by_another_path() {
    let lab = Lab::new(true);
    // `C:\link` is `C:\`. The disk in memory doesn't know the names there, so a rename would go through, as Windows' does.
    lab.disk.add_dir(&at(r"C:\link\same"));
    lab.disk.add_dir(&at(r"C:\link\same\folder"));
    for n in 0..20 {
        lab.file(&format!(r"C:\same\{n}.txt"), "only one");
    }
    lab.file(r"C:\same\folder\inside.txt", "only one");
    lab.file(r"C:\other\a.txt", "another folder");
    let before = lab.everything();
    let mut items: Vec<_> = (0..20).map(|n| at(&format!(r"C:\same\{n}.txt"))).collect();
    items.push(at(r"C:\same\folder"));
    let job = start(&lab, true, items, r"C:\link\same");
    let questions = lab.asks(&job);
    assert_eq!(questions.len(), 21);
    for question in &questions {
        let problem = problem(question);
        assert_eq!(problem.kind, ProblemKind::IntoItself);
        // "... is in that folder already."
        assert_eq!(problem.error.kind(), ErrorKind::AlreadyExists);
    }
    job.skip_problems();
    let outcome = lab.ends(&job);
    assert_eq!((outcome.items, outcome.undo), (0, Undoable::No));
    assert_eq!(lab.everything(), before);
    // Another folder there is another folder.
    let outcome = lab.run(Request::move_to(
        [at(r"C:\other\a.txt")],
        at(r"C:\link\same"),
    ));
    assert_eq!((outcome.items, outcome.undo), (1, Undoable::Yes));
}

/// Then nothing was replaced, and it can be undone.
#[test]
fn a_late_answer_about_a_file_that_is_gone() {
    let lab = Lab::new(true);
    lab.dated(r"C:\in\a.txt", "new", 20);
    lab.dated(r"D:\out\a.txt", "old", 10);
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\in\a.txt")], at(r"D:\out")));
    let questions = lab.asks(&job);
    use bex_core::backend::Backend as _;
    lab.disk.delete(&at(r"D:\out\a.txt")).unwrap();
    job.answer(questions[0].id, Answer::Replace);
    assert_eq!(lab.ends(&job).undo, Undoable::Yes);
}

/// Everything at once: names that meet in every way, on eight threads.
#[test]
fn many_that_meet() {
    for rule in [
        OnConflict::Replace,
        OnConflict::ReplaceOlder,
        OnConflict::KeepBoth,
    ] {
        let lab = Lab::new(true);
        let mut items = Vec::new();
        for folder in 0..40 {
            for name in ["x.txt", "X.TXT", "y.txt"] {
                let path = format!(r"C:\{folder:02}\{name}");
                if lab.text(&path).is_none() {
                    lab.file(&path, &format!("{folder} {name}"));
                    items.push(at(&path));
                }
            }
        }
        let outcome = lab.run(Request::move_to(items.clone(), at(r"D:\out")).on_conflict(rule));
        assert_eq!((outcome.problem_count, outcome.skipped), (0, 0));
        let mut texts: Vec<_> = texts(&lab, r"D:\out").into_iter().map(|t| t.1).collect();
        texts.sort();
        texts.dedup();
        assert_eq!(texts.len(), items.len(), "{rule:?}");
    }
}

#[test]
fn another_connection_loss_is_still_a_question() {
    let lab = Lab::new(true);
    lab.file(r"C:\in\a.txt", "a");
    *lab.crowd.after_copy.lock().unwrap() = Some(Box::new(|_| Err(ErrorKind::Offline.into())));
    let job = lab
        .engine
        .start(Request::move_to([at(r"C:\in\a.txt")], at(r"D:\out")).on_conflict(OnConflict::Skip));
    // Three attempts by itself, ten seconds in all.
    let questions = lab.asks(&job);
    assert_eq!(problem(&questions[0]).kind, ProblemKind::ConnectionLost);
    *lab.crowd.after_copy.lock().unwrap() = None;
    job.retry_problems();
    let outcome = lab.ends(&job);
    assert_eq!((outcome.items, outcome.skipped), (1, 0));
    assert_eq!(texts(&lab, r"D:\out"), [("a.txt".into(), "a".into())]);
}

/// Where thousands of names are taken, the folder is listed once, and nobody asks about each file. The answers, and what
/// becomes of the files, are the same.
#[test]
fn many_taken_names_are_found_in_one_listing() {
    const FILES: usize = 600;
    for moves in [false, true] {
        for into in [r"D:\out", r"C:\out"] {
            let lab = Lab::new(true);
            for n in 0..FILES {
                lab.file(&format!(r"C:\in\{n}.TXT"), "new");
                lab.file(&format!(r"{into}\{n}.txt"), &format!("old {n}"));
            }
            lab.file(r"C:\in\only.txt", "new");
            lab.disk.add_dir(&at(&format!(r"{into}\5.txt.d")));
            let items: Vec<_> = (lab.below(r"C:\in").iter())
                .map(|name| at(&format!(r"C:\in\{name}")))
                .collect();
            let (stats, lists) = (lab.disk.calls(Op::Stat), lab.disk.calls(Op::List));
            let job = lab.engine.start(match moves {
                true => Request::move_to(items, at(into)),
                false => Request::copy(items, at(into)),
            });
            assert_eq!(job.wait_for(LONG), Phase::NeedsAnswer);
            let questions = job.questions();
            assert_eq!(questions.len(), FILES);
            for question in &questions {
                let Ask::Conflict(conflict) = &question.ask else {
                    panic!("{question:?}")
                };
                let name = conflict.to.to_string().to_lowercase();
                let there = lab.disk.stat(&conflict.to).unwrap();
                assert_eq!(conflict.old.size, there.size);
                assert_eq!(conflict.old.modified, there.modified);
                assert!(name.ends_with(&conflict.old.name.as_ref().display().to_lowercase()));
                assert!(!conflict.from_this_job);
            }
            let stats = lab.disk.calls(Op::Stat) - stats - FILES;
            assert!(lab.disk.calls(Op::List) - lists <= 1);
            // One for each item itself, and a few until the folder was listed.
            assert!(stats < FILES + 150, "{stats} questions about files");

            // One is changed before the person answers, and one is gone. The first is asked about again.
            lab.file(&format!(r"{into}\7.txt"), "somebody's newer one");
            lab.disk.delete(&at(&format!(r"{into}\8.txt"))).unwrap();
            job.answer_many(questions.iter().map(|q| (q.id, Answer::Replace)));
            assert_eq!(job.wait_for(LONG), Phase::NeedsAnswer);
            assert_eq!(job.questions().len(), 1);
            assert_eq!(
                lab.text(&format!(r"{into}\7.txt")).unwrap(),
                "somebody's newer one"
            );
            job.answer(job.questions()[0].id, Answer::Skip);
            let outcome = job.wait();
            assert_eq!((outcome.items, outcome.skipped), (FILES as u64, 1));
            for n in (0..FILES).filter(|n| *n != 7) {
                assert_eq!(lab.text(&format!(r"{into}\{n}.txt")).unwrap(), "new");
            }
            assert_eq!(lab.text(r"C:\in\7.TXT").unwrap(), "new");
        }
    }
}

/// A listing says that a name is taken, and not that the file is another one.
#[test]
fn a_folder_under_another_letter_is_still_the_same_folder() {
    let lab = Lab::new(true);
    for n in 0..50 {
        lab.file(&format!(r"C:\in\{n}.txt"), "only one");
        // `X:` is `C:`: the disk in memory needs the names there as well.
        lab.file(&format!(r"X:\in\{n}.txt"), "only one");
    }
    for rule in [
        OnConflict::Ask,
        OnConflict::Replace,
        OnConflict::ReplaceOlder,
    ] {
        let items = (0..50).map(|n| at(&format!(r"C:\in\{n}.txt")));
        let request = Request::move_to(items, at(r"X:\in")).on_conflict(rule);
        let outcome = lab.run(request.on_error(OnError::Skip));
        assert_eq!((outcome.items, outcome.problem_count), (0, 50));
        let itself = |problem: &Problem| problem.kind == ProblemKind::IntoItself;
        assert!(outcome.problems.iter().all(itself));
        for n in 0..50 {
            assert_eq!(lab.text(&format!(r"C:\in\{n}.txt")).unwrap(), "only one");
        }
    }
}
