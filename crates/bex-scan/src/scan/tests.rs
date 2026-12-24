use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    sync::mpsc::{Receiver, channel},
};

use bex_core::{
    backend::Backend,
    entry::{Attrs, Entry, FileId, Kind},
    location::Scheme,
    path::LocalPath,
    testing::{MemBackend, Op, at},
};
use bex_platform::Services;
use proptest::prelude::*;

use super::*;
use crate::{SizeBy, Usage};

const WAIT: Duration = Duration::from_secs(20);

struct Test {
    disk: MemBackend,
    backends: Backends,
}

/// A scan and its calls.
struct Running {
    scan: Scan,
    woken: Receiver<()>,
}

impl Test {
    fn new(files: &[(&str, usize)]) -> Self {
        let disk = MemBackend::new();
        for (path, size) in files {
            disk.add_file(&at(path), vec![0; *size]);
        }
        let backends = Backends::new();
        for scheme in [Scheme::Local, Scheme::S3] {
            let disk = disk.clone();
            backends.register(scheme, move |_, _| Ok(Arc::new(disk.clone())));
        }
        Self { disk, backends }
    }

    fn start(&self, root: &str) -> Running {
        start(&self.backends, at(root))
    }

    /// Starts and waits for the end.
    fn scan(&self, root: &str) -> Running {
        let running = self.start(root);
        running.wait();
        running
    }
}

fn start(backends: &Backends, root: Location) -> Running {
    let (tx, woken) = channel();
    let places = Services::fallback().places;
    let scan = Scan::start(backends, places, root, move || _ = tx.send(()));
    Running { scan, woken }
}

impl Running {
    fn wait_until(&self, what: &str, done: impl Fn(&Scan) -> bool) {
        let end = Instant::now() + WAIT;
        while !done(&self.scan) {
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "{what}: {:?}", self.scan.status());
            let _ = self.woken.recv_timeout(left.min(Duration::from_millis(20)));
        }
    }

    /// Until everything that was asked for so far is done.
    fn wait(&self) -> Phase {
        let (tx, rx) = channel();
        self.scan.0.worker.post(move || tx.send(()).unwrap());
        rx.recv_timeout(WAIT).expect("the scan should end");
        self.scan.status().phase
    }

    fn find(&self, path: &str) -> NodeId {
        self.scan.tree().find(&at(path)).expect(path)
    }

    fn usage(&self, path: &str) -> Usage {
        self.scan.tree().usage(self.find(path))
    }

    /// Size, files, folders.
    fn sums(&self, path: &str) -> (u64, u32, u32) {
        let usage = self.usage(path);
        (usage.size, usage.files, usage.folders)
    }
}

/// For [`Backend::delete_many`].
fn go_on(_: u64, _: &Location) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

/// All there is to know about a tree, by path.
fn dump(tree: &Tree) -> BTreeMap<String, (Usage, bool, FolderState)> {
    let mut all = BTreeMap::new();
    let mut add = |node| {
        let at = tree.location(node).unwrap();
        assert_eq!(tree.find(&at), Some(node), "{at}");
        let what = (tree.usage(node), tree.is_folder(node), tree.state(node));
        assert_eq!(all.insert(at.to_string(), what), None);
    };
    add(NodeId::ROOT);
    tree.for_each_below(NodeId::ROOT, &mut add);
    // Totals are what is below, nothing else.
    for (path, (usage, folder, _)) in &all {
        if *folder {
            let tree_node = tree.find(&at(path)).unwrap();
            let mut sum = Usage::default();
            tree.for_each_below(tree_node, |node| {
                if tree.is_folder(node) {
                    sum.folders += 1;
                } else {
                    sum = sum.plus(tree.usage(node));
                }
            });
            assert_eq!(sum, *usage, "{path}");
        }
    }
    all
}

const PROJECT: &[(&str, usize)] = &[
    (r"C:\a.txt", 10),
    (r"C:\src\main.rs", 200),
    (r"C:\src\lib\one.rs", 30),
    (r"C:\src\lib\two.rs", 40),
    (r"C:\photos\1.jpg", 5000),
];

#[test]
fn sizes_and_counts() {
    let test = Test::new(PROJECT);
    test.disk.add_dir(&at(r"C:\empty"));
    let running = test.scan(r"C:\");
    assert_eq!(running.scan.status().phase, Phase::Done);
    assert_eq!(running.sums(r"C:\"), (5280, 5, 4));
    assert_eq!(running.sums(r"C:\src"), (270, 3, 1));
    assert_eq!(running.sums(r"C:\src\lib"), (70, 2, 0));
    assert_eq!(running.sums(r"C:\empty"), (0, 0, 0));
    assert_eq!(running.scan.status().found, running.scan.tree().total());
    assert_eq!(dump(&running.scan.tree()).len(), 10);

    let tree = running.scan.tree();
    let names = |nodes: Vec<NodeId>| {
        nodes
            .into_iter()
            .map(|n| tree.display(n).into_owned())
            .collect::<Vec<_>>()
    };
    let top = NodeId::ROOT;
    assert_eq!(
        names(tree.children_by_size(top, SizeBy::Content)),
        ["photos", "src", "a.txt", "empty"]
    );
    assert_eq!(
        names(tree.largest_files(top, SizeBy::Content, 3)),
        ["1.jpg", "main.rs", "two.rs"]
    );
    assert_eq!(
        names(tree.largest_folders(top, SizeBy::Content, 9)),
        ["photos", "src", "lib"]
    );
    assert_eq!(
        tree.find(&at(r"c:\SRC\Lib\ONE.rs")),
        Some(running.find(r"C:\src\lib\one.rs"))
    );
    assert_eq!(tree.find(&at(r"C:\src\nope")), None);
    assert_eq!(tree.find(&at(r"D:\")), None);
}

#[test]
fn a_part_of_a_drive_and_a_bucket() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\src");
    assert_eq!(running.sums(r"C:\src"), (270, 3, 1));

    let test = Test::new(&[
        ("s3://bucket/logs/2026/a.log", 100),
        ("s3://bucket/logs/b.log", 20),
        ("s3://bucket/index.html", 3),
    ]);
    let running = test.scan("s3://bucket/");
    assert_eq!(running.sums("s3://bucket/"), (123, 3, 2));
    assert_eq!(running.usage("s3://bucket/logs/").on_disk, 120);
    // Keys tell case apart.
    assert_eq!(running.scan.tree().find(&at("s3://bucket/LOGS/")), None);
    let running = test.scan("s3://bucket/logs/");
    assert_eq!(running.sums("s3://bucket/logs/"), (120, 2, 1));
}

#[test]
fn links_are_not_followed_and_online_folders_left_alone() {
    let test = Test::new(PROJECT);
    test.disk.add_dir(&at(r"C:\loop"));
    test.disk
        .edit(&at(r"C:\loop"), |e| e.attrs |= Attrs::JUNCTION);
    test.disk
        .add_file(&at(r"C:\OneDrive\big.iso"), vec![0; 9000]);
    test.disk
        .add_file(&at(r"C:\OneDrive\local.txt"), vec![0; 5]);
    test.disk.edit(&at(r"C:\OneDrive\big.iso"), |e| {
        e.attrs |= Attrs::DEHYDRATED;
        e.allocated = Some(0);
    });
    test.disk.add_file(&at(r"C:\OneDrive\far\x"), vec![0; 7]);
    test.disk.edit(&at(r"C:\OneDrive\far"), |e| {
        e.attrs |= Attrs::from_windows(0x40_0010, 0);
    });
    // Marked by hand, as backup programs did. It is here all the same.
    test.disk.add_file(&at(r"C:\old\backup.bak"), vec![0; 60]);
    test.disk.edit(&at(r"C:\old"), |e| {
        e.attrs |= Attrs::from_windows(0x1010, 0);
    });
    let listed = test.disk.calls(Op::List);
    let running = test.scan(r"C:\");
    assert_eq!(test.disk.calls(Op::List) - listed, 6, "not the two");

    let tree = running.scan.tree();
    let junction = running.find(r"C:\loop");
    assert_eq!(tree.kind(junction), Kind::Folder);
    assert!(!tree.is_folder(junction) && tree.attrs(junction).is_link());
    assert_eq!(running.sums(r"C:\loop"), (0, 0, 0));
    let online = running.usage(r"C:\OneDrive");
    assert_eq!((online.size, online.on_disk, online.files), (9005, 5, 2));
    assert_eq!(running.sums(r"C:\old"), (60, 1, 0));
    assert_eq!(
        tree.state(running.find(r"C:\OneDrive\far")),
        FolderState::Online
    );
    assert_eq!(running.scan.status().phase, Phase::Done);
}

#[test]
fn folders_that_cant_be_read() {
    let test = Test::new(PROJECT);
    test.disk
        .refuse(&at(r"C:\src\lib"), Some(ErrorKind::AccessDenied));
    let running = test.scan(r"C:\");
    let tree = running.scan.tree();
    let lib = running.find(r"C:\src\lib");
    assert_eq!(tree.unreadable(), [(lib, ErrorKind::AccessDenied)]);
    assert_eq!(running.scan.status().unreadable, 1);
    assert_eq!(running.sums(r"C:\src"), (200, 1, 1));

    // It can be read now, and then not any more: what is known stays.
    test.disk.refuse(&at(r"C:\src\lib"), None);
    running.scan.rescan();
    running.wait();
    assert_eq!(running.sums(r"C:\src"), (270, 3, 1));
    assert!(running.scan.tree().unreadable().is_empty());
    for _ in 0..2 {
        test.disk
            .refuse(&at(r"C:\src\lib"), Some(ErrorKind::Offline));
        running.scan.rescan();
        running.wait();
        assert_eq!(running.sums(r"C:\src"), (270, 3, 1));
        assert_eq!(running.scan.tree().unreadable().len(), 1);
    }
}

#[test]
fn the_place_itself_cant_be_read() {
    let test = Test::new(PROJECT);
    test.disk.refuse(&at(r"C:\"), Some(ErrorKind::Offline));
    let running = test.scan(r"C:\");
    let failed = |phase| matches!(phase, Phase::Failed(e) if e.kind() == ErrorKind::Offline);
    assert!(failed(running.scan.status().phase));
    test.disk.refuse(&at(r"C:\"), None);
    running.scan.rescan();
    assert_eq!(running.wait(), Phase::Done);
    assert_eq!(running.sums(r"C:\"), (5280, 5, 3));
    // Unplugged.
    test.disk.refuse(&at(r"C:\"), Some(ErrorKind::Offline));
    running.scan.rescan();
    assert!(failed(running.wait()));
    assert_eq!(running.sums(r"C:\"), (5280, 5, 3));

    let running = test.scan(r"D:\");
    assert!(
        matches!(running.scan.status().phase, Phase::Failed(e) if e.kind() == ErrorKind::NotFound)
    );
    let running = test.scan(r"C:\a.txt");
    assert!(matches!(running.scan.status().phase, Phase::Failed(_)));
}

#[test]
fn stopping_keeps_what_was_found() {
    let test = Test::new(PROJECT);
    let gate = test.disk.stall(Op::List, 3);
    let running = test.start(r"C:\");
    gate.wait();
    running.wait_until("some of it", |scan| scan.status().found.files > 0);
    assert_eq!(running.scan.status().phase, Phase::Scanning);
    let start = Instant::now();
    running.scan.stop();
    running.wait_until("stopped", |scan| scan.status().phase == Phase::Stopped);
    // The listing that is stuck is not waited for.
    assert!(start.elapsed() < STOP_WAIT * 4, "{:?}", start.elapsed());
    let tree = running.scan.tree();
    assert!(tree.total().files > 0 && tree.waiting() > 0);
    dump(&tree);
    gate.release();

    running.scan.rescan();
    assert_eq!(running.wait(), Phase::Done);
    assert_eq!(running.sums(r"C:\"), (5280, 5, 3));
    assert_eq!(running.scan.tree().waiting(), 0);
}

#[test]
fn a_stop_right_after_the_start_counts() {
    let test = Test::new(PROJECT);
    let running = test.start(r"C:\");
    running.scan.rescan();
    running.scan.stop();
    assert!(matches!(running.wait(), Phase::Stopped | Phase::Done));
    let lists = test.disk.calls(Op::List);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(test.disk.calls(Op::List), lists, "nothing goes on");
}

#[test]
fn dropping_ends_everything() {
    let test = Test::new(PROJECT);
    let gate = test.disk.stall(Op::List, 2);
    let running = test.start(r"C:\");
    gate.wait();
    let shared = Arc::downgrade(&running.scan.0);
    let tree = Arc::downgrade(&running.scan.tree());
    drop(running);
    let end = Instant::now() + WAIT;
    while shared.strong_count() > 0 || tree.strong_count() > 0 {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(1));
    }
}

/// The last one to let go of a tree frees it, and that should not be the main thread.
#[test]
fn a_tree_is_freed_elsewhere() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\");
    let tree = Arc::downgrade(&running.scan.tree());
    let worker = running.scan.0.worker.clone();
    let (tx, rx) = channel::<()>();
    worker.post(move || _ = rx.recv());
    drop(running);
    assert_eq!(tree.strong_count(), 1, "waits for its turn");
    drop(tx);
    let (tx, rx) = channel();
    worker.post(move || tx.send(()).unwrap());
    rx.recv_timeout(WAIT).unwrap();
    assert_eq!(tree.strong_count(), 0);
}

#[test]
fn a_rescan_that_finds_nothing_new_changes_nothing() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\");
    let before = running.scan.tree();
    running.scan.rescan();
    assert_eq!(running.wait(), Phase::Done);
    let after = running.scan.tree();
    assert_eq!(dump(&before), dump(&after));
    assert_eq!(
        before.find(&at(r"C:\src\main.rs")),
        after.find(&at(r"C:\src\main.rs"))
    );
    assert_eq!(after.slots(), (before.slots().0, 0));
}

#[test]
fn changes_are_found() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\");
    let before = running.scan.tree();
    test.disk.add_file(&at(r"C:\src\main.rs"), vec![0; 1000]);
    test.disk.add_file(&at(r"C:\src\new\deep\x.rs"), vec![0; 7]);
    test.disk.delete(&at(r"C:\src\lib\one.rs")).unwrap();

    // Only the folder itself: what is new in it is read completely, what was known is not.
    running.scan.refresh(vec![at(r"C:\src")]);
    assert_eq!(running.wait(), Phase::Done);
    assert_eq!(running.sums(r"C:\src"), (1077, 4, 3));
    assert_eq!(running.sums(r"C:\src\lib"), (70, 2, 0));
    // With everything below.
    running.scan.rescan_folder(at(r"C:\src"));
    running.wait();
    assert_eq!(running.sums(r"C:\src"), (1047, 3, 3));
    assert_eq!(running.sums(r"C:\"), (6057, 5, 5));
    assert_eq!(before.total().size, 5280, "older trees stay as they were");
    let fresh = test.scan(r"C:\");
    assert_eq!(dump(&running.scan.tree()), dump(&fresh.scan.tree()));

    // A place nobody heard of leads to the folder above that is known.
    test.disk
        .add_file(&at(r"C:\photos\2026\may\2.jpg"), vec![0; 50]);
    running
        .scan
        .refresh(vec![at(r"C:\photos\2026\may"), at(r"D:\elsewhere")]);
    running.wait();
    assert_eq!(running.sums(r"C:\photos"), (5050, 2, 2));
    // A folder that is gone.
    test.disk
        .delete_many(&[at(r"C:\src\new")], &Cancel::new(), &mut go_on)
        .unwrap();
    running.scan.refresh(vec![at(r"C:\src\new")]);
    running.wait();
    assert_eq!(running.sums(r"C:\src"), (1040, 2, 1));
    assert_eq!(running.scan.status().phase, Phase::Done);
}

#[test]
fn removing_and_putting_back() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\");
    let tree = running.scan.tree();
    let items = vec![running.find(r"C:\src"), running.find(r"C:\a.txt")];
    running.scan.remove(&tree, items.clone());
    running.wait();
    assert_eq!(running.sums(r"C:\"), (5000, 1, 1));
    let now = running.scan.tree();
    assert!(!now.is_live(items[0]) && !now.is_live(items[1]) && tree.is_live(items[0]));
    assert_eq!(now.find(&at(r"C:\src\main.rs")), None);
    // Twice, the top, or from inside something that is gone: nothing happens.
    let inside = tree.find(&at(r"C:\src\lib")).unwrap();
    running
        .scan
        .remove(&tree, vec![items[0], NodeId::ROOT, inside]);
    running.wait();
    assert_eq!(running.sums(r"C:\"), (5000, 1, 1));
    // Undone: it was on the disk all the time.
    running.scan.refresh(vec![at(r"C:\")]);
    running.wait();
    assert_eq!(dump(&running.scan.tree()), dump(&tree));
}

#[test]
fn removing_while_the_scan_runs() {
    let test = Test::new(PROJECT);
    let gate = test.disk.stall(Op::List, 2); // some folder at the top
    let running = test.start(r"C:\");
    gate.wait();
    running.wait_until("the top", |scan| scan.tree().find(&at(r"C:\src")).is_some());
    let tree = running.scan.tree();
    let folders = [r"C:\src", r"C:\photos"].map(|path| tree.find(&at(path)).unwrap());
    running.scan.remove(&tree, folders.to_vec());
    running.wait_until("gone", |scan| scan.tree().find(&at(r"C:\src")).is_none());
    gate.release();
    assert_eq!(running.wait(), Phase::Done);
    assert_eq!(running.sums(r"C:\"), (10, 1, 0));
}

#[test]
fn removing_places() {
    let test = Test::new(PROJECT);
    test.disk.add_file(&at(r"C:\src\lib\ONE.RS.bak"), "12345");
    let running = test.scan(r"C:\");
    let before = running.scan.tree();
    let remove = |places: &[&str]| {
        let places = places.iter().map(|path| at(path)).collect();
        running.scan.remove_places(places);
        running.wait();
    };
    // Nothing that is known: elsewhere, unknown, the place itself.
    remove(&[r"D:\a.txt", r"C:\src\nope", r"C:\nope\a.txt", r"C:\"]);
    assert!(Arc::ptr_eq(&running.scan.tree(), &before), "no news");
    // Windows doesn't tell case apart. One twice, one inside another.
    remove(&[
        r"c:\SRC\Lib\one.RS",
        r"C:\src\lib\one.rs",
        r"C:\photos",
        r"C:\photos\1.jpg",
        r"C:\nope",
    ]);
    assert_eq!(running.sums(r"C:\"), (255, 4, 2));
    assert_eq!(running.sums(r"C:\src\lib"), (45, 2, 0));
    // It was on the disk all the time.
    running.scan.refresh(vec![at(r"C:\"), at(r"C:\src\lib")]);
    running.wait();
    assert_eq!(dump(&running.scan.tree()), dump(&before));
}

/// S3 tells case apart, and a folder from an object with the same name.
#[test]
fn removing_objects() {
    let test = Test::new(&[
        ("s3://bucket/a", 1),
        ("s3://bucket/A", 20),
        ("s3://bucket/a/b", 300),
    ]);
    let running = test.scan("s3://bucket/");
    let tree = running.scan.tree();
    let is_folder = |path| tree.is_folder(tree.find(&at(path)).unwrap());
    assert!(is_folder("s3://bucket/a/") && !is_folder("s3://bucket/a"));
    let left = |path| {
        let running = test.scan("s3://bucket/");
        running.scan.remove_places([at(path)].into());
        running.wait();
        running.sums("s3://bucket/").0
    };
    assert_eq!(left("s3://bucket/a"), 320);
    assert_eq!(left("s3://bucket/A"), 301);
    assert_eq!(left("s3://bucket/a/"), 21);
}

#[test]
fn removing_places_while_the_scan_runs() {
    let test = Test::new(PROJECT);
    let gate = test.disk.stall(Op::List, 2); // some folder at the top
    let running = test.start(r"C:\");
    gate.wait();
    running.wait_until("the top", |scan| scan.tree().find(&at(r"C:\src")).is_some());
    running
        .scan
        .remove_places([at(r"C:\src"), at(r"C:\photos")].into());
    running.wait_until("gone", |scan| scan.tree().find(&at(r"C:\src")).is_none());
    gate.release();
    assert_eq!(running.wait(), Phase::Done);
    assert_eq!(running.sums(r"C:\"), (10, 1, 0));
}

/// Something changed, but not in what this scan looks at.
#[test]
fn changes_elsewhere_are_not_looked_at() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\src");
    let (before, woken) = (running.scan.tree(), running.woken.try_iter().count());
    assert!(woken > 0);
    running
        .scan
        .refresh(vec![at(r"C:\"), at(r"C:\photos"), at(r"D:\src")]);
    assert_eq!(running.wait(), Phase::Done);
    assert!(Arc::ptr_eq(&running.scan.tree(), &before));
    assert_eq!(running.woken.try_iter().count(), 0);
}

/// A command that is still waiting when the scan is dropped finds nothing to work on, which is no reason to panic.
#[test]
fn nothing_is_done_for_a_scan_that_is_dropped() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\");
    let shared = running.scan.0.clone();
    let tree = running.scan.tree();
    drop(running);
    assert!(shared.last_tree().is_none());
    let list = test.disk.calls(Op::List);
    for command in [
        Command::Remove(vec![NodeId::ROOT], tree.generation()),
        Command::RemovePlaces([at(r"C:\src")].into()),
        Command::Read {
            folders: vec![at(r"C:\src")],
            deep: true,
        },
    ] {
        shared.commands.0.send(command).unwrap();
        serve(&Arc::downgrade(&shared), &shared.commands.1);
    }
    assert_eq!(test.disk.calls(Op::List), list);
}

/// A folder that is deleted and made again between two looks isn't the one that is known.
#[test]
fn a_folder_in_the_place_of_another() {
    let test = Test::new(PROJECT);
    let running = test.scan(r"C:\");
    let before = running.usage(r"C:\src");
    let gone = test
        .disk
        .delete_many(&[at(r"C:\src")], &Cancel::new(), &mut go_on);
    assert!(gone.unwrap().is_empty());
    test.disk.add_file(&at(r"C:\src\lib\new.rs"), "1234");
    running.scan.refresh(vec![at(r"C:\")]);
    running.wait();
    assert_ne!(running.usage(r"C:\src"), before);
    let fresh = test.scan(r"C:\");
    assert_eq!(dump(&running.scan.tree()), dump(&fresh.scan.tree()));
}

/// `C:\Windows\System32\a.dll` has a second name in `WinSxS`.
#[test]
fn hard_links_count_once() {
    let test = Test::new(&[
        (r"C:\Windows\WinSxS\x\a.dll", 1000),
        (r"C:\Windows\WinSxS\x\old.dll", 300),
        (r"C:\Windows\System32\a.dll", 1000),
        (r"C:\Windows\System32\b.dll", 50),
    ]);
    let (long, short) = (r"C:\Windows\WinSxS\x\a.dll", r"C:\Windows\System32\a.dll");
    for name in [long, short] {
        test.disk.edit(&at(name), |e| e.id = Some(FileId::new(77)));
    }
    let running = test.scan(r"C:\");
    let check = |sys32: u64, sxs: u64| {
        assert_eq!(running.usage(r"C:\Windows\System32").size, sys32);
        assert_eq!(running.usage(r"C:\Windows\WinSxS").size, sxs);
        assert_eq!(running.usage(r"C:\").size, sys32 + sxs);
        dump(&running.scan.tree());
    };
    for _ in 0..3 {
        check(1050, 300);
        let tree = running.scan.tree();
        let (long, short) = (running.find(long), running.find(short));
        assert!(tree.is_counted_elsewhere(long) && !tree.is_counted_elsewhere(short));
        assert!(tree.is_hard_link(long) && tree.is_hard_link(short));
        assert_eq!((tree.usage(long).size, tree.size(long)), (0, 1000));
        running.scan.rescan_folder(at(r"C:\Windows\WinSxS"));
        running.wait();
    }
    assert_eq!(running.usage(r"C:\").files, 4, "names, as in a folder");

    // Deleting one of the names frees nothing.
    running
        .scan
        .remove(&running.scan.tree(), vec![running.find(short)]);
    running.wait();
    check(50, 1300);
    assert!(!running.scan.tree().is_hard_link(running.find(long)));
    running.scan.refresh(vec![at(r"C:\Windows\System32")]);
    running.wait();
    check(1050, 300);

    // The name is another file now, of the same size.
    test.disk.edit(&at(short), |e| e.id = Some(FileId::new(78)));
    running.scan.refresh(vec![at(r"C:\Windows\System32")]);
    running.wait();
    check(1050, 1300);
}

#[test]
fn numbers_of_a_long_listing_move_while_it_is_read() {
    let files: Vec<_> = (0..LONG_LISTING * 3)
        .map(|i| (format!("s3://bucket/{i}"), 1))
        .collect();
    let files: Vec<_> = files.iter().map(|(p, s)| (p.as_str(), *s)).collect();
    let test = Test::new(&files);
    test.disk.set_batch(1000);
    let gate = test.disk.stall(Op::Batch, 12);
    let running = test.start("s3://bucket/");
    gate.wait();
    assert_eq!(running.scan.status().found.size, LONG_LISTING as u64 * 2);
    // Stopping in the middle of it keeps that part.
    running.scan.stop();
    gate.release();
    assert_eq!(running.wait(), Phase::Stopped);
    let found = running.scan.status().found;
    assert!((11_000..=12_000).contains(&found.size), "{found:?}");
    assert_eq!(found, running.scan.tree().total());
    assert_eq!(
        running.scan.tree().state(NodeId::ROOT),
        FolderState::Waiting
    );
}

#[test]
fn a_worn_tree_is_made_anew() {
    let test = Test::new(PROJECT);
    let names: Vec<_> = (0..6000).map(|i| format!(r"C:\many\{i}")).collect();
    for name in &names {
        test.disk.add_file(&at(name), "x");
    }
    for (name, id) in [(r"C:\a.txt", 5), (r"C:\src\main.rs", 5)] {
        test.disk
            .edit(&at(name), |e| e.id = Some(FileId::new(id + 1_000_000)));
    }
    let running = test.scan(r"C:\");
    let generation = running.scan.tree().generation();
    let old = running.scan.tree();
    for i in 0..3 {
        test.disk.add_file(&at(&format!(r"C:\many\new {i}")), "x");
        running.scan.refresh(vec![at(r"C:\many")]);
        running.wait();
    }
    let tree = running.scan.tree();
    assert!(tree.generation() > generation && tree.slots().0 < 13_000);
    assert!(tree.is_hard_link(running.find(r"C:\src\main.rs")));
    let fresh = test.scan(r"C:\");
    assert_eq!(dump(&tree), dump(&fresh.scan.tree()));
    // Numbers of the old tree mean something else now.
    running.scan.remove(&old, vec![NodeId(3)]);
    running.wait();
    assert_eq!(running.scan.tree().total(), tree.total());
}

#[test]
fn a_real_disk() {
    let temp = tempfile::tempdir().unwrap();
    let root = Location::Local(LocalPath::from_path(temp.path()).unwrap());
    let path = |name: &str| temp.path().join(name);
    std::fs::create_dir_all(path("a/b")).unwrap();
    std::fs::write(path("a/b/big"), vec![1; 100_000]).unwrap();
    std::fs::write(path("a/small"), "x").unwrap();
    std::fs::hard_link(path("a/b/big"), path("again")).unwrap();
    let backends = Backends::new();
    bex_platform::register_disks(&backends);
    let running = start(&backends, root.clone());
    running.wait();
    let tree = running.scan.tree();
    let total = tree.total();
    assert_eq!((total.size, total.files, total.folders), (100_001, 3, 2));
    assert!((100_000..150_000).contains(&total.on_disk), "{total:?}");
    let again = tree
        .find(&root.child("again", Kind::File).unwrap())
        .unwrap();
    assert!(tree.is_hard_link(again) && !tree.is_counted_elsewhere(again));
    let modified = tree.modified(again);
    assert!(Time::now().since(modified) < Duration::from_secs(60));
}

fn saved(saved: &Saved) -> Vec<u8> {
    let mut file = Vec::new();
    saved.write(&mut file).unwrap();
    file
}

#[test]
fn coming_back_later() {
    let test = Test::new(PROJECT);
    for name in [r"C:\a.txt", r"C:\src\main.rs"] {
        test.disk
            .edit(&at(name), |e| e.id = Some(FileId::new(1_000_000)));
    }
    test.disk
        .refuse(&at(r"C:\photos"), Some(ErrorKind::AccessDenied));
    let first = test.scan(r"C:\");
    // Something is gone, so that the numbers in the file are not those in memory.
    let gone = vec![first.find(r"C:\src\lib")];
    first.scan.remove(&first.scan.tree(), gone);
    first.wait();
    let file = saved(&first.scan.saved().unwrap());
    let read = Saved::read(&file[..]).unwrap();
    assert_eq!(
        dump(&read.tree),
        dump(&first.scan.tree())
            .into_iter()
            .map(|(path, (usage, folder, state))| {
                let state = match state {
                    FolderState::Unreadable(_) => FolderState::Unreadable(ErrorKind::Other),
                    state => state,
                };
                (path, (usage, folder, state))
            })
            .collect()
    );
    assert_eq!(read.started, first.scan.status().started);

    test.disk.refuse(&at(r"C:\photos"), None);
    test.disk.delete(&at(r"C:\a.txt")).unwrap();
    let gate = test.disk.stall(Op::List, 1);
    let (tx, woken) = channel();
    let places = Services::fallback().places;
    let scan = Scan::resume(&test.backends, places, read, move || _ = tx.send(()));
    let second = Running { scan, woken };
    gate.wait();
    let status = second.scan.status();
    assert_eq!(
        (status.phase, status.found),
        (Phase::Updating, first.scan.tree().total())
    );
    assert_eq!(status.started, first.scan.status().started);
    assert_eq!(second.scan.tree().total(), first.scan.tree().total());
    gate.release();
    assert_eq!(second.wait(), Phase::Done);
    assert!(second.scan.status().started > first.scan.status().started);
    assert_eq!(
        dump(&second.scan.tree()),
        dump(&test.scan(r"C:\").scan.tree())
    );
}

#[test]
fn damaged_files() {
    let test = Test::new(PROJECT);
    for name in [r"C:\a.txt", r"C:\src\main.rs"] {
        test.disk
            .edit(&at(name), |e| e.id = Some(FileId::new(1_000_000)));
    }
    let file = saved(&test.scan(r"C:\").scan.saved().unwrap());
    for end in 0..file.len() {
        assert!(Saved::read(&file[..end]).is_err(), "{end}");
    }
    for at in 0..file.len() {
        for bit in 0..8 {
            let mut file = file.clone();
            file[at] ^= 1 << bit;
            if let Ok(read) = Saved::read(&file[..]) {
                // Wrong, but nothing that could go wrong with it.
                let mut tree = Tree::clone(&read.tree);
                tree.for_each_below(NodeId::ROOT, |node| _ = tree.location(node));
                tree.settle_links(&mut |_| None);
                assert!(tree.compacted().total().files < 100);
            }
        }
    }
}

/// Something that happens to a disk.
#[derive(Clone, Debug)]
enum Change {
    Write(String, u8, u8),
    MakeFolder(String),
    Delete(String),
}

fn paths() -> impl Strategy<Value = String> {
    proptest::collection::vec("[ab]", 1..5).prop_map(|parts| format!(r"C:\{}", parts.join("\\")))
}

fn changes() -> impl Strategy<Value = Vec<(Change, bool)>> {
    let change = prop_oneof![
        4 => (paths(), 0u8..20, 0u8..6).prop_map(|(p, size, id)| Change::Write(p + ".f", size, id)),
        1 => paths().prop_map(Change::MakeFolder),
        2 => (paths(), any::<bool>()).prop_map(|(p, f)| Change::Delete(if f { p + ".f" } else { p })),
    ];
    proptest::collection::vec((change, proptest::bool::weighted(0.3)), 1..30)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// Following changes gives the same tree as a new scan, whatever happens in whichever order. With hard links that
    /// takes a rescan, because a file that had one name isn't recognized by its second one.
    #[test]
    fn following_is_as_good_as_starting_over(changes in changes(), links: bool) {
        let test = Test::new(&[(r"C:\start.f", 3)]);
        let running = test.scan(r"C:\");
        let mut touched = Vec::new();
        for (change, look) in changes {
            // Folders on the way that are made as well: a watcher tells of each.
            let (Change::Write(path, ..) | Change::MakeFolder(path) | Change::Delete(path)) = &change;
            let mut above = at(path).parent();
            while let Some(folder) = above {
                above = folder.parent();
                if !matches!(change, Change::Delete(_)) && test.disk.stat(&folder).is_err() {
                    touched.extend(above.clone());
                }
            }
            let place = match change {
                Change::Write(path, size, id) => {
                    test.disk.add_file(&at(&path), vec![0; size.into()]);
                    // A few files share their identity and size, as hard links do.
                    if links && id > 0 {
                        test.disk.add_file(&at(&path), vec![0; id.into()]);
                        test.disk.edit(&at(&path), |e: &mut Entry| {
                            e.id = Some(FileId::new(900 + u128::from(id)));
                        });
                    }
                    at(&path)
                }
                Change::MakeFolder(path) => {
                    test.disk.add_dir(&at(&path));
                    at(&path)
                }
                Change::Delete(path) => {
                    let _ = test.disk.delete_many(&[at(&path)], &Cancel::new(), &mut go_on);
                    at(&path)
                }
            };
            touched.push(place.parent().unwrap());
            if look {
                running.scan.refresh(std::mem::take(&mut touched));
            }
        }
        running.scan.refresh(touched);
        running.wait();
        // Only what is new was settled, and that is as good as everything.
        let tree = running.scan.tree();
        let mut settled = Tree::clone(&tree);
        settled.settle_all_links();
        prop_assert_eq!(dump(&tree), dump(&settled));
        let fresh = test.scan(r"C:\");
        if !links {
            prop_assert_eq!(dump(&running.scan.tree()), dump(&fresh.scan.tree()));
        }
        running.scan.rescan();
        running.wait();
        prop_assert_eq!(dump(&running.scan.tree()), dump(&fresh.scan.tree()));
    }
}
