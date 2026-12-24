//! Copying, moving, deleting, renaming and making things, without anything going wrong.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use bex_core::{
    entry::{Attrs, Time},
    testing::{Op, at},
};
use bex_ops::*;
use lab::*;

const TREE: [&str; 9] = [
    "a.txt",
    "empty",
    "other",
    r"other\e.txt",
    "sub",
    r"sub\b.txt",
    r"sub\deep",
    r"sub\deep\c.txt",
    r"sub\deep\d.txt",
];

#[test]
fn copies_a_tree() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        let outcome = lab.run(Request::copy([at(r"C:\in")], at(r"D:\out")));
        assert_eq!(lab.below(r"D:\out\in"), TREE);
        assert_eq!(lab.below(r"C:\in"), TREE);
        assert_eq!(lab.text(r"D:\out\in\sub\b.txt").unwrap().len(), 6000);
        assert_eq!((outcome.items, outcome.bytes), (10, 11_004));
        assert_eq!((outcome.skipped, outcome.problem_count), (0, 0));
        assert_eq!(outcome.results, [at(r"D:\out\in")]);
        assert_eq!(outcome.folders, [at(r"D:\out")]);
        assert_eq!(outcome.undo, Undoable::Yes);
        let copied = entry(&lab, r"D:\out\in\a.txt");
        assert_eq!(copied.modified.unix_seconds(), Some(1_600_000_000));
        if real {
            // Set after the content had arrived.
            let folder = entry(&lab, r"D:\out\in\sub");
            assert_eq!(folder.modified.unix_seconds(), Some(1_000));
        }
    }
}

#[test]
fn moves_within_a_volume_in_one_step() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        let outcome = lab.run(Request::move_to([at(r"C:\in")], at(r"C:\out")));
        assert_eq!(lab.below(r"C:\out\in"), TREE);
        assert_eq!(lab.disk.calls(Op::Rename), 1);
        assert_eq!(lab.disk.calls(Op::List), 0);
        assert_eq!((outcome.items, outcome.bytes), (1, 0));
        assert_eq!(outcome.folders, [at(r"C:\out"), at(r"C:\")]);
    }
}

#[test]
fn moves_to_another_volume() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        let outcome = lab.run(Request::move_to([at(r"C:\in")], at(r"D:\out")));
        assert_eq!(lab.below(r"D:\out\in"), TREE);
        assert!(!lab.disk.tree().contains(&r"C:\in".to_owned()));
        assert_eq!((outcome.items, outcome.bytes), (10, 11_004));
    }
}

#[test]
fn what_moves_to_another_volume_is_as_old_as_before() {
    let lab = Lab::new(true);
    lab.tree();
    lab.file(r"D:\out\in\sub\own.txt", "own");
    lab.file(r"D:\out\in\a.txt", "replaced");
    lab.created_long_ago();
    let before = lab.created();
    let request = Request::move_to([at(r"C:\in")], at(r"D:\out"));
    let outcome = lab.run(request.on_conflict(OnConflict::Replace));
    assert_eq!(outcome.problem_count, 0, "{outcome:?}");
    let now = lab.created();
    for path in TREE {
        let there = format!(r"D:\out\in\{path}");
        // A folder that was there already is still that one.
        let is_merged = path == "sub";
        let was = if is_merged {
            there.clone()
        } else {
            format!(r"C:\in\{path}")
        };
        assert_eq!(now[&there], before[&was], "{path}");
    }

    // A copy is new.
    lab.run(Request::copy([at(r"D:\out\in")], at(r"C:\out")));
    let copied = lab.created();
    for path in TREE {
        let there = &copied[&format!(r"C:\out\in\{path}")];
        assert!(before.values().all(|old| old < there), "{path}");
    }
}

#[test]
fn moving_into_a_folder_that_exists_merges() {
    for real in BOTH {
        for to in [r"C:\out", r"D:\out"] {
            let lab = Lab::new(real);
            lab.tree();
            lab.file(&format!(r"{to}\in\sub\own.txt"), "own");
            let outcome = lab.run(Request::move_to([at(r"C:\in")], at(to)));
            assert_eq!(outcome.problem_count, 0, "{outcome:?}");
            let mut expected = TREE.to_vec();
            expected.push(r"sub\own.txt");
            expected.sort();
            assert_eq!(lab.below(&format!(r"{to}\in")), expected);
            assert!(!lab.disk.tree().contains(&r"C:\in".to_owned()));
        }
    }
}

#[test]
fn copies_in_the_same_folder_get_a_name() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        for _ in 0..3 {
            let items = [at(r"C:\in\a.txt"), at(r"C:\in\sub")];
            let outcome = lab.run(Request::copy(items, at(r"C:\in")));
            assert_eq!(outcome.results.len(), 2);
        }
        let below = lab.below(r"C:\in");
        for name in [
            "a - Copy.txt",
            "a - Copy (2).txt",
            "a - Copy (3).txt",
            "sub - Copy",
            r"sub - Copy (3)\deep\c.txt",
        ] {
            assert!(
                below.contains(&name.to_owned()),
                "{name} is not in {below:?}"
            );
        }
        assert_eq!(lab.text(r"C:\in\a - Copy (2).txt").unwrap(), "a");
    }
}

#[test]
fn moving_to_where_it_is_does_nothing() {
    let lab = Lab::new(true);
    lab.tree();
    let before = lab.everything();
    let outcome = lab.run(Request::move_to(
        [at(r"C:\in\a.txt"), at(r"C:\in\sub")],
        at(r"C:\in"),
    ));
    assert_eq!(lab.everything(), before);
    assert_eq!((outcome.problem_count, outcome.undo), (0, Undoable::No));
}

#[test]
fn deletes_for_good() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        lab.file(r"C:\stays.txt", "");
        if real {
            lab.disk.edit(&at(r"C:\in\a.txt"), |e| {
                e.attrs.insert(Attrs::READ_ONLY);
            });
        }
        // What isn't there is no reason to ask, but it wasn't deleted either.
        let gone = at(r"C:\gone.txt");
        let outcome = lab.run(Request::delete([at(r"C:\in"), gone.clone()]));
        assert_eq!((outcome.problem_count, outcome.skipped), (1, 1));
        assert_eq!(outcome.items, 10, "with everything in it, {real}");
        assert_eq!(outcome.problems[0].kind, ProblemKind::SourceGone);
        let recycled = lab.run(Request::recycle([gone]));
        assert_eq!((recycled.items, recycled.skipped), (0, 1));
        assert_eq!(recycled.problems[0].kind, ProblemKind::SourceGone);
        assert_eq!(
            lab.disk.tree(),
            [
                r"C:\",
                r"C:\$Recycle.Bin",
                r"C:\out",
                r"C:\stays.txt",
                r"D:\",
                r"D:\out",
                r"E:\",
                r"E:\out"
            ]
        );
        assert_eq!(outcome.undo, Undoable::No);
        // It takes its place all the same: see order_of_steps.rs.
        let next = lab.engine.next_undo().map(|next| next.kind);
        assert_eq!(next, Some(JobKind::Delete));
    }
}

#[test]
fn links_are_not_followed() {
    // `C:\in\link` is a junction. That the disk in memory can show something behind it is the trap.
    for (request, remains) in [
        (Request::delete([at(r"C:\in")]), false),
        (Request::copy([at(r"C:\in")], at(r"D:\out")), true),
        (Request::move_to([at(r"C:\in")], at(r"D:\out")), false),
    ] {
        let lab = Lab::new(true);
        lab.file(r"C:\in\a.txt", "a");
        lab.disk.add_dir(&at(r"C:\in\link"));
        lab.disk
            .edit(&at(r"C:\in\link"), |e| e.attrs |= Attrs::JUNCTION);
        let copies = !matches!(lab.engine.start(request).wait().undo, Undoable::No);
        assert_eq!(lab.disk.calls(Op::List), 1, "only C:\\in itself");
        assert_eq!(!lab.below(r"C:\in").is_empty(), remains);
        if copies {
            let link = entry(&lab, r"D:\out\in\link");
            assert!(link.attrs.is_link());
        }
    }
}

#[test]
fn a_folder_that_becomes_a_link_is_not_emptied() {
    let lab = Lab::new(true);
    lab.file(r"C:\in\sub\precious.txt", "p");
    let gate = lab.disk.stall(Op::List, 1);
    let job = lab.engine.start(Request::delete([at(r"C:\in")]));
    gate.wait();
    // Between the listing and the visit, somebody replaces the folder. The disk says so when asked again.
    let second = lab.disk.stall(Op::Stat, 1);
    gate.release();
    second.wait();
    lab.disk
        .edit(&at(r"C:\in\sub"), |e| e.attrs |= Attrs::JUNCTION);
    second.release();
    let questions = lab.asks(&job);
    // A junction in the memory disk still counts as a folder with something in it, so deleting it fails. On Windows
    // only the junction goes. What matters is that nobody went inside.
    assert_eq!(questions.len(), 1);
    assert!(lab.text(r"C:\in\sub\precious.txt").is_some());
    job.cancel();
}

#[test]
fn renames() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        let outcome = lab.run(Request::rename(at(r"C:\in\a.txt"), "b.txt".into()));
        assert_eq!(outcome.results, [at(r"C:\in\b.txt")]);
        assert_eq!(lab.text(r"C:\in\b.txt").unwrap(), "a");
        // Only the case.
        lab.run(Request::rename(at(r"C:\in\b.txt"), "B.txt".into()));
        assert!(lab.below(r"C:\in").contains(&"B.txt".to_owned()));

        // Taken: no question, because the person is still typing.
        let outcome = lab.run(Request::rename(at(r"C:\in\B.txt"), "sub".into()));
        assert_eq!(outcome.problems[0].kind, ProblemKind::NameTaken);
        assert!(!outcome.cancelled);
        assert_eq!(lab.text(r"C:\in\B.txt").unwrap(), "a");

        for bad in ["a:b", "con", "x.", ""] {
            let job = lab
                .engine
                .start(Request::rename(at(r"C:\in\B.txt"), bad.into()));
            let questions = lab.asks(&job);
            assert_eq!(problem(&questions[0]).kind, ProblemKind::BadName, "{bad}");
            job.cancel();
        }
    }
}

#[test]
fn makes_folders_and_files() {
    let lab = Lab::new(true);
    lab.tree();
    let folder = || Request::new_folder(at(r"C:\in"), "New folder".into());
    assert_eq!(lab.run(folder()).results, [at(r"C:\in\New folder")]);
    assert_eq!(lab.run(folder()).results, [at(r"C:\in\New folder (2)")]);
    let file = || Request::new_file(at(r"C:\in"), "a.txt".into());
    assert_eq!(lab.run(file()).results, [at(r"C:\in\a (2).txt")]);
    assert_eq!(lab.text(r"C:\in\a.txt").unwrap(), "a");
    let outcome = lab.run(file().on_conflict(OnConflict::Fail));
    assert_eq!(outcome.problems[0].kind, ProblemKind::NameTaken);
    assert_eq!(outcome.problems[0].at, at(r"C:\in\a.txt"));
}

#[test]
fn a_folder_does_not_go_into_itself() {
    let lab = Lab::new(true);
    lab.tree();
    let before = lab.everything();
    let copy = |to: &str| Request::copy([at(r"C:\in")], at(to));
    let move_to = |to: &str| Request::move_to([at(r"C:\in")], at(to));
    for request in [
        copy(r"C:\in"),
        copy(r"c:\IN\sub\deep"),
        move_to(r"C:\in"),
        move_to(r"C:\in\sub"),
    ] {
        let outcome = lab.run(request.on_error(OnError::Skip));
        assert_eq!(outcome.problems[0].kind, ProblemKind::IntoItself);
        assert_eq!(lab.everything(), before);
    }
    // Next to itself is fine, also when the name begins the same.
    lab.disk.add_dir(&at(r"C:\in2"));
    lab.run(copy(r"C:\in2"));
    assert_eq!(lab.below(r"C:\in2\in"), TREE);
}

#[test]
fn uploads_and_downloads() {
    for real in BOTH {
        let lab = Lab::new(real);
        lab.tree();
        let bucket = at("s3://bucket/");
        let outcome = lab.run(Request::copy([at(r"C:\in")], bucket.clone()));
        assert_eq!(outcome.problem_count, 0, "{outcome:?}");
        assert_eq!(outcome.undo, Undoable::No, "nothing in S3 can be undone");
        let cloud = lab.cloud.tree();
        assert!(cloud.contains(&"s3://bucket/in/sub/deep/c.txt".to_owned()));
        // Only the folder without anything in it has to be made.
        assert!(cloud.contains(&"s3://bucket/in/empty/".to_owned()));
        assert_eq!(lab.cloud.calls(Op::CreateDir), 1);

        let folder = at("s3://bucket/in/");
        let outcome = lab.run(Request::copy([folder.clone()], at(r"D:\out")));
        assert_eq!(outcome.problem_count, 0, "{outcome:?}");
        assert_eq!(lab.below(r"D:\out\in"), TREE);
        assert_eq!(lab.text(r"D:\out\in\sub\b.txt").unwrap().len(), 6000);
        assert_eq!(outcome.undo, Undoable::Yes, "the downloads can go");

        // Within S3 the content stays there.
        let reads = lab.cloud.calls(Op::OpenRead);
        lab.run(Request::copy([folder.clone()], at("s3://bucket/copy/")));
        assert_eq!(lab.cloud.calls(Op::OpenRead), reads);
        assert!(
            lab.cloud
                .tree()
                .contains(&"s3://bucket/copy/in/other/e.txt".to_owned())
        );

        // Renaming a folder in S3 is a copy of everything and a delete.
        lab.run(Request::rename(at("s3://bucket/copy/in/"), "new".into()));
        let cloud = lab.cloud.tree();
        assert!(cloud.contains(&"s3://bucket/copy/new/a.txt".to_owned()));
        assert!(
            !cloud.iter().any(|key| key.contains("copy/in/")),
            "{cloud:?}"
        );

        let outcome = lab.run(Request::move_to([folder], at(r"C:\out")));
        assert_eq!(lab.below(r"C:\out\in"), TREE);
        assert_eq!(outcome.problem_count, 0, "{outcome:?}");
        assert!(
            !lab.cloud
                .tree()
                .iter()
                .any(|key| key.contains("bucket/in/"))
        );
        assert_eq!(outcome.undo, Undoable::No);
        assert!(
            lab.engine
                .next_undo()
                .is_some_and(|u| u.kind == JobKind::Move)
        );

        let outcome = lab.run(Request::delete([at("s3://bucket/copy/")]));
        assert_eq!(outcome.problem_count, 0, "{outcome:?}");
        assert!(!lab.cloud.tree().iter().any(|key| key.contains("copy")));
    }
}

#[test]
fn names_from_elsewhere_that_windows_refuses() {
    let lab = Lab::new(true);
    lab.cloud.add_file(&at("s3://bucket/x/a:b.txt"), "1");
    lab.cloud.add_file(&at("s3://bucket/x/aux"), "2");
    lab.cloud.add_file(&at("s3://bucket/x/fine.txt"), "3");
    let job = lab
        .engine
        .start(Request::copy([at("s3://bucket/x/")], at(r"D:\out")));
    let questions = lab.asks(&job);
    assert_eq!(questions.len(), 2);
    assert_eq!(lab.below(r"D:\out"), ["x", r"x\fine.txt"]);
    for question in &questions {
        let problem = problem(question);
        assert_eq!(problem.kind, ProblemKind::BadName);
        let name = format!("ok {}", problem.at.file_name().unwrap().as_bytes().len());
        assert!(job.answer(question.id, Answer::Rename(name.as_str().into())));
    }
    lab.ends(&job);
    assert_eq!(lab.below(r"D:\out\x"), ["fine.txt", "ok 3", "ok 7"]);
}

#[test]
fn a_large_file_goes_in_chunks() {
    let lab = Lab::new(false);
    let content: Vec<u8> = (0..5_000_001u32).map(|n| (n % 251) as u8).collect();
    lab.disk.add_file(&at(r"C:\in\large.bin"), content.clone());
    let outcome = lab.run(Request::copy([at(r"C:\in\large.bin")], at("s3://bucket/")));
    assert_eq!(outcome.bytes, 5_000_001);
    assert_eq!(
        lab.cloud.content(&at("s3://bucket/large.bin")).unwrap(),
        content
    );
    assert!(lab.disk.calls(Op::Read) >= 5);
}

#[test]
fn files_keep_to_their_lanes() {
    // Whether the person chose the files or a folder with them.
    for chosen in [true, false] {
        for (lanes, most) in [((1, 0), (1, 1, 1)), ((8, 2), (9, 2, 11))] {
            let lab = Lab::with(true, |setup| {
                let (small, large) = lanes;
                setup.lanes = Some(Lanes { small, large });
            });
            let names: Vec<_> = (0..40).map(|n| format!(r"C:\in\{n}")).collect();
            for (n, name) in names.iter().enumerate() {
                let size = if n % 3 == 0 { 1 << 20 } else { 10 };
                lab.disk.add_file(&at(name), vec![0; size]);
            }
            let sources: Vec<_> = match chosen {
                true => names.iter().map(|name| at(name)).collect(),
                false => vec![at(r"C:\in")],
            };
            lab.run(Request::copy(sources, at(r"D:\out")));
            let (small, large, all) = lab.crowd.most();
            assert!(
                small <= most.0 && large <= most.1 && all <= most.2,
                "{chosen} {lanes:?}: {small} small, {large} large, {all} at once"
            );
            assert_eq!(large, most.1, "{chosen} {lanes:?}: the lane is used");
        }
    }
}

#[test]
fn one_rename_at_a_time() {
    let lab = Lab::new(true);
    let names: Vec<_> = (0..200).map(|n| format!(r"C:\in\{n}")).collect();
    names.iter().for_each(|name| lab.file(name, "x"));
    // Files that were chosen, a folder that is merged into one that exists, and both back again.
    lab.run(Request::move_to(names.iter().map(|n| at(n)), at(r"C:\out")));
    assert_eq!(lab.below(r"C:\out").len(), 200);
    lab.file(r"C:\new\out\more", "x");
    let merge = Request::move_to([at(r"C:\out")], at(r"C:\new"));
    assert_eq!(lab.run(merge).problem_count, 0);
    assert_eq!(lab.below(r"C:\new\out").len(), 201);
    lab.undo();
    lab.undo();
    assert_eq!(lab.below(r"C:\in").len(), 200);
    assert_eq!(lab.crowd.most_renames(), 1);
}

#[test]
fn work_starts_with_the_first_item_found() {
    let lab = Lab::new(true);
    for n in 0..100 {
        lab.file(&format!(r"C:\in\{n}.txt"), "x");
    }
    lab.disk.set_batch(10);
    let gate = lab.disk.stall(Op::Batch, 6);
    let job = lab
        .engine
        .start(Request::copy([at(r"C:\in")], at(r"D:\out")));
    gate.wait();
    // The listing hangs in the middle, and what it gave is copied meanwhile.
    let start = std::time::Instant::now();
    while lab.below(r"D:\out\in").len() < 50 {
        assert!(start.elapsed() < LONG);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let status = job.status();
    assert_eq!(status.phase, Phase::Running);
    assert_eq!((status.fraction, status.remaining), (None, None));
    assert_eq!(status.progress.items_total, 51);
    gate.release();
    assert_eq!(lab.ends(&job).items, 101);
    assert_eq!(job.status().fraction, Some(1.0));
}

#[test]
fn dates_of_what_is_there_stay() {
    let lab = Lab::new(true);
    lab.tree();
    lab.disk.add_dir(&at(r"D:\out\in"));
    let old = Time::from_unix(77, 0);
    lab.disk.edit(&at(r"D:\out\in"), |e| e.modified = old);
    lab.run(Request::copy([at(r"C:\in")], at(r"D:\out")));
    assert_eq!(entry(&lab, r"D:\out\in").modified, old);
}

#[test]
fn work_of_other_engines() {
    let lab = Lab::new(true);
    let disk = lab.disk.clone();
    let job = lab.engine.run(
        JobKind::Extract,
        vec![at(r"C:\photos.zip")],
        Some(at(r"C:\out")),
        move |job| {
            job.ctl().stats.add_total(1, 5);
            job.ctl().stats.finish_total();
            let new = at(r"C:\out\photos");
            disk.add_file(&at(r"C:\out\photos\1.jpg"), "12345");
            job.ctl().checkpoint()?;
            job.ctl().stats.add_bytes(5);
            job.ctl().stats.add_items(1);
            job.made(&new, &bex_core::entry::Entry::folder("photos"));
            Ok(())
        },
    );
    let outcome = lab.ends(&job);
    assert_eq!((outcome.items, outcome.bytes), (1, 5));
    assert_eq!(outcome.results, [at(r"C:\out\photos")]);
    assert_eq!(job.about().kind, JobKind::Extract);
    lab.undo();
    assert!(lab.below(r"C:\out").is_empty());
}
