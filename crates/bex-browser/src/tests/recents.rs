//! The section "Recent" of the navigation pane, and File Explorer's files on Home.

use bex_core::{Location, entry::Time, path::LocalPath};
use bex_ops::Request;
use bex_platform::{OutsidePin, OutsidePins, OutsideRecents, PinSource};
use bex_settings::State;

use super::{
    places::{Drives, world},
    *,
};
use crate::{pins, recents, shared::Shared, work::Then};

fn path(text: &str) -> LocalPath {
    LocalPath::parse(text).expect("a path")
}

/// File Explorer says this from now on. The files are given with the second they were opened in.
fn explorer(drives: &Drives, pins: &[&str], folders: &[&str], files: &[(&str, i64)]) {
    let pin = |at: &&str| OutsidePin {
        folder: path(at),
        name: None,
        group: None,
    };
    let files = files.iter();
    let says = OutsidePins {
        pins: pins.iter().map(pin).collect(),
        recents: OutsideRecents {
            files: files
                .map(|(at, when)| (path(at), Time::from_unix(*when, 0)))
                .collect(),
            folders: folders.iter().map(|at| path(at)).collect(),
        },
        version: None,
        note: String::new(),
    };
    drives.outside.lock().insert(PinSource::Explorer, Ok(says));
}

impl Fixture {
    /// The places in the section.
    fn section(&mut self) -> Vec<String> {
        self.cx.update(|_, cx| {
            let recent = Shared::of(cx).places.read(cx).recent();
            recent.iter().map(|r| r.location.to_string()).collect()
        })
    }

    fn work_in(&mut self, folder: &str) {
        self.cx.update(|_, cx| recents::worked_in(&at(folder), cx));
        self.settle();
    }

    fn has_section(&mut self, what: &str, places: &[&str]) {
        for _ in 0..1000 {
            if self.section() == places {
                return;
            }
            self.settle();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(self.section(), places, "{what}");
    }

    fn run(&mut self, request: Request) {
        let tab = self.tab.clone();
        self.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| tab.start(request, Then::Select, window, cx));
        });
    }
}

/// `C:\work` is pinned. `C:` is a disk of this PC and `N:` is on a server.
fn with_explorer(cx: &mut TestAppContext, folders: &[&str]) -> (Fixture, Drives) {
    let (mut f, _, drives) = world(cx, r"C:\work", "CN", false, |disk| {
        small(disk);
        disk.add_file(&at(r"C:\in\x.txt"), vec![1]);
        disk.add_dir(&at(r"C:\out"));
        disk.add_file(&at(r"C:\more\y.txt"), vec![1]);
    });
    explorer(&drives, &[r"C:\team"], folders, &[]);
    f.look();
    (f, drives)
}

#[gpui::test]
fn folders_that_were_worked_in_count(cx: &mut TestAppContext) {
    let (mut f, _) = with_explorer(cx, &[]);
    assert!(!f.shows("nav.recent"), "no name over nothing");
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(r"C:\in"), None, cx)));
    f.loaded();
    assert!(f.section().is_empty(), "only passed through");

    f.run(Request::copy([at(r"C:\in\x.txt")], at(r"C:\out")));
    f.has_section("copied into one, from another", &[r"C:\out"]);
    f.run(Request::new_folder(at(r"C:\in"), "new".into()));
    f.has_section("made", &[r"C:\in", r"C:\out"]);
    f.run(Request::move_to([at(r"C:\in\x.txt")], at(r"C:\work\sub")));
    f.has_section("moved", &[r"C:\work\sub", r"C:\in", r"C:\out"]);
    f.run(Request::delete([at(r"C:\work\Zoo")]));
    f.run(Request::delete([at(r"C:\in\new")]));
    f.settle();
    f.has_section("pinned", &[r"C:\work\sub", r"C:\in", r"C:\out"]);

    f.run(Request::delete([
        at(r"C:\out\x.txt"),
        at(r"C:\work\a.txt"),
        at(r"C:\more\y.txt"),
    ]));
    let many = [r"C:\more", r"C:\work\sub", r"C:\in", r"C:\out"];
    f.has_section("deleted in several, one of them pinned", &many);

    f.click(0, Modifiers::none()); // the folder is empty by now
    f.work_in("s3://bucket/reports/");
    f.work_in(r"\\files02\team");
    let far = [r"\\files02\team", "s3://bucket/reports/", r"C:\more"];
    assert_eq!(f.section()[..3], far);
    for no in [r"\\files02", "s3://"] {
        f.work_in(no);
    }
    let archive = at(r"C:\in\a.zip").enter_archive();
    f.cx.update(|_, cx| recents::worked_in(&archive, cx));
    assert_eq!(f.section()[..3], far, "a server, the buckets, an archive");
}

#[gpui::test]
fn a_file_that_is_opened_counts_for_its_folder(cx: &mut TestAppContext) {
    let (mut f, _) = with_explorer(cx, &[]);
    let tab = f.tab.clone();
    let copy = crate::extract::opened_folder().join("1").join("a.txt");
    let copy = Location::Local(LocalPath::from_path(&copy).expect("a path"));
    for file in [copy, at(r"C:\out\a.txt")] {
        f.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| {
                tab.open_file(file, bex_platform::OpenAs::Default, window, cx);
            });
        });
        f.settle();
    }
    f.has_section("not where the copy is", &[r"C:\out"]);
}

#[gpui::test]
fn the_section_is_calm(cx: &mut TestAppContext) {
    let (mut f, drives) = with_explorer(cx, &[r"C:\e1", r"C:\team", r"N:\e2", r"C:\e3"]);
    assert_eq!(f.section(), [r"C:\e1", r"N:\e2", r"C:\e3"]);
    f.work_in(r"C:\a");
    f.work_in(r"C:\e3");
    let all = [r"C:\a", r"C:\e1", r"N:\e2", r"C:\e3"];
    assert_eq!(f.section(), all, "one of Explorer's keeps its place too");
    // Explorer changes its mind about the order, and has another one.
    let now = [r"C:\new", r"C:\e3", r"N:\e2", r"C:\e1"];
    explorer(&drives, &[], &now, &[]);
    f.look();
    assert_eq!(f.section(), [&all[..], &[r"C:\new"]].concat());
    // A click changes nothing that can be seen.
    let before = f.section();
    f.press("nav.recent:e1", MouseButton::Left);
    f.loaded();
    assert_eq!(f.place(), r"C:\e1");
    assert_eq!(f.section(), before);
    f.work_in(r"C:\b");
    f.work_in(r"C:\c");
    // N:\e2 is Explorer's alone, and goes before those that were worked in.
    let five = [r"C:\c", r"C:\b", r"C:\a", r"C:\e1", r"C:\e3"];
    assert_eq!(f.section(), five);
    f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.explorer_pins = false));
    f.settle();
    assert_eq!(f.section(), five, "these were worked in here");
}

#[gpui::test]
fn recents_can_be_pinned_and_removed(cx: &mut TestAppContext) {
    let (mut f, _) = with_explorer(cx, &[r"C:\e1", r"C:\e2"]);
    for folder in 1..=6 {
        f.work_in(&format!(r"C:\{folder}"));
    }
    assert_eq!(f.section(), [r"C:\6", r"C:\5", r"C:\4", r"C:\3", r"C:\2"]);
    f.press("nav.recent:4", MouseButton::Right);
    let ids = ["menu.openinnewtab", "menu.pin", "menu.copypath"];
    for id in ids.into_iter().chain(["menu.properties"]) {
        assert!(f.shows(id), "{id}");
    }
    f.press("menu.removerecent", MouseButton::Left);
    let left = [r"C:\6", r"C:\5", r"C:\3", r"C:\2", r"C:\1"];
    assert_eq!(f.section(), left, "the next one comes up");
    f.cx.update(|_, cx| pins::set_pinned(&at(r"C:\5"), true, cx));
    f.settle();
    let left = [r"C:\6", r"C:\3", r"C:\2", r"C:\1", r"C:\e1"];
    assert_eq!(f.section(), left);
    f.work_in(r"C:\5");
    assert_eq!(f.section(), left, "it is pinned");

    // One of Explorer's stays away too, also in the next run.
    f.press("nav.recent:e1", MouseButton::Right);
    f.press("menu.removerecent", MouseButton::Left);
    let left = [r"C:\6", r"C:\3", r"C:\2", r"C:\1", r"C:\e2"];
    assert_eq!(f.section(), left);
    let state = f.cx.update(|_, cx| AppState::store(cx).get());
    let text = serde_json::to_string(&*state).expect("text");
    let state: State = serde_json::from_str(&text).expect("a state");
    let next = recents::section(
        &state.recent_folders,
        &[path(r"C:\e1"), path(r"C:\e2")],
        &state.hidden_recents,
        |at| state.pinned.iter().flatten().any(|pin| pin.0.is_same(at)),
    );
    let next: Vec<String> = next.iter().map(Location::to_string).collect();
    assert_eq!(next, left);
    f.work_in(r"C:\e1");
    assert_eq!(f.section()[0], r"C:\e1", "until it is worked in");

    f.press("nav.recent", MouseButton::Left);
    assert!(!f.shows("nav.recent:6"));
    let state = f.cx.update(|_, cx| AppState::store(cx).get());
    assert_eq!(state.closed_sections, ["nav.recent"]);
}

#[gpui::test]
fn home_has_the_files_of_explorer_too(cx: &mut TestAppContext) {
    let (mut f, drives) = with_explorer(cx, &[]);
    f.cx.update(|_, cx| {
        AppState::update(cx, |state| {
            state.file_opened(&at(r"C:\work\a.txt"), Time::from_unix(100, 0));
            state.file_opened(&at(r"C:\work\b.txt"), Time::from_unix(300, 0));
        });
    });
    let theirs = [
        (r"N:\off\late.txt", 400),
        (r"c:\WORK\A.txt", 200), // later than Bex has it
        (r"C:\work\b.txt", 50),
        (r"C:\old.txt", 0),
    ];
    explorer(&drives, &[], &[], &theirs);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(Location::Home, None, cx)));
    f.look();
    let files = |f: &mut Fixture| -> Vec<String> {
        f.tab.read_with(&f.cx, |tab, cx| {
            let things = tab.things(cx).into_iter();
            let files = things.filter(|thing| !thing.item().entry.kind.is_container());
            files.map(|file| file.location().to_string()).collect()
        })
    };
    let all = [
        r"N:\off\late.txt",
        r"C:\work\b.txt",
        r"C:\WORK\A.txt",
        r"C:\old.txt",
    ];
    assert_eq!(files(&mut f), all);
    f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.explorer_pins = false));
    f.settle();
    assert_eq!(files(&mut f), [r"C:\work\b.txt", r"C:\work\a.txt"]);
}
