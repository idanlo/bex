//! Folders that are pinned in File Explorer and bookmarked in Clover, among Bex's own.

use bex_core::{Error, Location, path::LocalPath, testing::Op};
use bex_platform::{OutsidePin, OutsidePins, OutsideRecents, PinGroup, PinSource};
use bex_workbench::{OpenIn, OverlayStack};
use gpui::AppContext as _;

use super::{
    places::{Drives, world},
    *,
};
use crate::{pins, shared::Shared};

pub(super) fn pin(folder: &str, name: Option<&str>, group: Option<&str>) -> OutsidePin {
    OutsidePin {
        folder: LocalPath::parse(folder).expect("a path"),
        name: name.map(str::to_owned),
        group: group.map(|name| in_group(name, 1)),
    }
}

pub(super) fn in_group(name: &str, place: usize) -> PinGroup {
    PinGroup {
        name: name.into(),
        place,
    }
}

/// Another program says something else from now on. Bex asks when its window comes to the front.
pub(super) fn say(drives: &Drives, of: PinSource, pins: Result<Vec<OutsidePin>, Error>) {
    let pins = pins.map(|pins| OutsidePins {
        pins,
        recents: OutsideRecents::default(),
        version: None,
        note: "as a test says".into(),
    });
    drives.outside.lock().insert(of, pins);
}

impl Fixture {
    pub(super) fn look(&mut self) {
        self.cx.update(|_, cx| {
            let places = Shared::of(cx).places.clone();
            places.update(cx, |places, cx| places.look_outside(cx));
        });
        for _ in 0..20 {
            self.settle();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Name, place, who keeps it, and whether it is greyed.
    fn pins(&mut self) -> Vec<String> {
        self.cx.update(|_, cx| {
            let pins = Shared::of(cx).places.read(cx).pinned();
            let line = |pin: &pins::Pinned| {
                let source = pin
                    .source
                    .map_or("Bex".into(), |source| format!("{source:?}"));
                let gone = if pin.unavailable { ", gone" } else { "" };
                format!("{} {} {source}{gone}", pin.name, pin.location)
            };
            pins.iter().map(line).collect()
        })
    }

    pub(super) fn set_pinned(&mut self, folder: &str, pinned: bool) {
        self.cx
            .update(|_, cx| pins::set_pinned(&at(folder), pinned, cx));
        self.settle();
    }
}

/// `C:` is a disk of this PC and `N:` is on a server.
pub(super) fn some_pins(cx: &mut TestAppContext) -> (Fixture, Drives) {
    let (mut f, _, drives) = world(cx, r"C:\work", "CN", false, |disk| {
        disk.add_dir(&at(r"C:\work\plans"));
        disk.add_file(&at(r"C:\work\a.txt"), vec![]);
    });
    say(
        &drives,
        PinSource::Explorer,
        Ok(vec![
            pin(r"c:\WORK\", None, None), // Bex has it already
            pin(r"N:\team", None, None),
            pin(r"C:\work\plans", None, None),
            pin(r"C:\work\old", None, None),
        ]),
    );
    say(
        &drives,
        PinSource::Clover,
        Ok(vec![
            pin("n:/TEAM", Some("The team"), None), // and Explorer has this one
            pin(r"\\files02\team", Some("team"), None),
            pin(r"\\files02\acme", Some("Acme"), Some("Customers")),
            pin(r"C:\work\a.txt", Some("A file"), None),
        ]),
    );
    f.look();
    (f, drives)
}

#[gpui::test]
fn one_list_without_doubles(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    let all = [
        r"work C:\work Bex",
        r"team N:\team Explorer",
        r"plans C:\work\plans Explorer",
        r"old C:\work\old Explorer, gone",
        r"team \\files02\team Clover",
        r"Acme \\files02\acme Clover",
    ];
    assert_eq!(f.pins(), all);
    let ids = f.cx.update(|_, cx| {
        let pins = Shared::of(cx).places.read(cx).pinned().iter();
        pins.map(|pin| pin.id.to_string()).collect::<Vec<_>>()
    });
    assert_eq!(
        ids,
        ["work", "team", "plans", "old", r"\\files02\team", "Acme"]
    );

    f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.explorer_pins = false));
    f.look();
    let clover = [
        all[0],
        r"The team n:\TEAM Clover",
        r"team \\files02\team Clover",
        r"Acme \\files02\acme Clover",
    ];
    assert_eq!(f.pins().len(), 4);
    assert_eq!(f.pins()[2..], clover[2..]);
    f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.clover_bookmarks = false));
    f.look();
    assert_eq!(f.pins(), all[..1]);
}

#[gpui::test]
fn explorers_pins_stand_as_in_explorer(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let explorer = |pins: &[&str]| {
        let pins = pins.iter().map(|at| pin(at, None, None)).collect();
        say(&drives, PinSource::Explorer, Ok(pins));
    };
    say(
        &drives,
        PinSource::Clover,
        Ok(vec![pin("C:/work", None, None)]),
    );
    explorer(&[r"N:\team", r"C:\work", r"N:\team\", r"C:\work\plans"]);
    f.look();
    let all = [
        r"team N:\team Explorer",
        r"work C:\work Bex",
        r"plans C:\work\plans Explorer",
    ];
    assert_eq!(f.pins(), all);

    // Pinning one here for the first time moves no other row.
    f.set_pinned(r"N:\mine", true);
    assert_eq!(f.pins()[..3], all);
    assert_eq!(f.pins()[3..], [r"mine N:\mine Bex"]);
    // Pinned in Explorer too, it goes to its place there.
    explorer(&[r"N:\mine", r"N:\team", r"C:\work", r"C:\work\plans"]);
    f.look();
    assert_eq!(f.pins()[0], r"mine N:\mine Bex");
    assert_eq!(f.pins()[1..], all);
    // Hidden and brought back, it is where it was.
    f.set_pinned(r"N:\team", false);
    assert_eq!(f.pins()[1..], all[1..]);
    f.set_pinned(r"N:\team", true);
    assert_eq!(f.pins()[1], r"team N:\team Bex");

    // Without Explorer's, Bex's own are in the order in which they were pinned.
    f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.explorer_pins = false));
    f.look();
    assert_eq!(
        f.pins(),
        [
            r"work C:\work Bex",
            r"mine N:\mine Bex",
            r"team N:\team Bex"
        ]
    );
}

/// Explorer is asked after the first frame, and no row may change its place then.
#[gpui::test]
fn the_next_start_begins_with_the_order_of_explorer(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let order = [r"N:\team", r"C:\work", r"C:\work\plans"];
    say(
        &drives,
        PinSource::Explorer,
        Ok(order.map(|at| pin(at, None, None)).into()),
    );
    say(&drives, PinSource::Clover, Ok(vec![]));
    f.look();
    let now = f.pins();
    assert!(now[0].starts_with("team") && now[1].starts_with("work"));
    // What the next process does before its window has drawn. It hears nothing from Explorer.
    say(
        &drives,
        PinSource::Explorer,
        Err(Error::other("nobody asks")),
    );
    let next = f.cx.update(|_, cx| {
        let shared = Shared::of(cx);
        let (services, icons) = (shared.services.clone(), shared.icons.clone());
        cx.new(|cx| crate::places::Places::new(&services, icons, None, cx))
    });
    let mut pins = Vec::new();
    for _ in 0..1000 {
        f.settle();
        pins = next.read_with(&f.cx, |places, _| {
            let pins = places.pinned().iter();
            pins.map(|pin| pin.location.to_string()).collect()
        });
        if !pins.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(pins, order);
}

#[gpui::test]
fn servers_are_never_asked_about_pins(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let only_far = |of| {
        let far = [r"N:\team", r"\\files02\team", r"\\off\gone"];
        say(&drives, of, Ok(far.map(|at| pin(at, None, None)).into()));
    };
    only_far(PinSource::Explorer);
    only_far(PinSource::Clover);
    f.look();
    let before = f.disk.calls(Op::Stat);
    f.look();
    // `C:\work` alone, once for each look. Without knowing the paths, this is what the disk in memory can tell.
    assert_eq!(f.disk.calls(Op::Stat), before + 1);
    assert_eq!(f.pins().len(), 4);
}

#[gpui::test]
fn unpinning_hides_what_others_keep(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    f.set_pinned(r"N:\team", false);
    f.set_pinned(r"C:\work", false);
    let left = [
        r"plans C:\work\plans Explorer",
        r"old C:\work\old Explorer, gone",
        r"team \\files02\team Clover",
        r"Acme \\files02\acme Clover",
    ];
    assert_eq!(f.pins(), left, "neither comes back from the other lists");
    f.look();
    assert_eq!(f.pins(), left);
    let hidden = |f: &mut Fixture| {
        let state = f.cx.update(|_, cx| AppState::get(cx));
        state.hidden_pins.len()
    };
    assert_eq!(hidden(&mut f), 2);
    // Pinned again here, it is Bex's own.
    f.set_pinned(r"N:\team", true);
    assert_eq!(f.pins()[0], r"team N:\team Bex");
    assert_eq!(hidden(&mut f), 1);
    f.cx.update(|_, cx| {
        let places = Shared::of(cx).places.clone();
        places.update(cx, |places, cx| places.show_hidden(cx));
    });
    f.settle();
    assert_eq!(f.pins().len(), 6);

    // Gone there, gone here. Something that can't be read changes nothing.
    say(&drives, PinSource::Clover, Ok(vec![]));
    say(&drives, PinSource::Explorer, Err(Error::other("in use")));
    f.look();
    assert_eq!(f.pins().len(), 4);
    say(&drives, PinSource::Explorer, Ok(vec![]));
    f.look();
    assert_eq!(f.pins(), [r"team N:\team Bex"]);
}

#[gpui::test]
fn a_pin_turns_grey_when_it_does_not_open(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    assert_eq!(f.pins()[1], r"team N:\team Explorer");
    let go = |f: &mut Fixture, to: &str| {
        let (tab, to) = (f.tab.clone(), at(to));
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(to, None, cx)));
    };
    f.disk.refuse(&at(r"N:\team"), Some(ErrorKind::Offline));
    go(&mut f, r"N:\team");
    f.until("it failed", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.is_finished())
    });
    f.settle();
    assert_eq!(f.pins()[1], r"team N:\team Explorer, gone");

    // Bex asks before it tries again.
    let asks = |f: &mut Fixture| {
        f.cx.update(|window, cx| {
            let workbench = Workbench::of(window, cx).expect("a workbench");
            pins::open(at(r"N:\team"), OpenIn::Here, &workbench, window, cx);
            OverlayStack::has_keyboard(window, cx)
        })
    };
    assert!(asks(&mut f));
    f.keys("escape");
    f.disk.refuse(&at(r"N:\team"), None);
    f.disk.add_dir(&at(r"N:\team"));
    go(&mut f, r"C:\work");
    f.loaded();
    go(&mut f, r"N:\team");
    f.loaded();
    assert_eq!(f.pins()[1], r"team N:\team Explorer");
    assert!(!asks(&mut f));
}

#[gpui::test]
fn bookmark_folders_are_rows_that_open(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    assert!(f.shows("nav.pinned:team"));
    assert!(!f.shows("nav.pinned:Acme"), "it is closed at first");
    f.press("nav.pinned.group:Customers", MouseButton::Left);
    assert!(f.shows("nav.pinned:Acme"));
    f.press("nav.pinned.group:Customers", MouseButton::Left);
    assert!(!f.shows("nav.pinned:Acme"));
}

#[gpui::test]
fn bookmark_folders_are_in_the_order_of_clover(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let old = "Work \u{203A} Old";
    let entries = [
        ("zulu", None),
        ("yankee", Some((old, 2))), // Clover's menu "Work" starts with its folder "Old"
        ("alpha", Some(("Work", 1))),
        ("lima", None),
        ("echo", Some(("Work", 3))), // another folder of the same name
        ("delta", Some(("Archive", 4))),
        ("lima", Some(("Archive", 4))),
    ];
    let entries = entries.map(|(name, group)| OutsidePin {
        group: group.map(|(name, place)| in_group(name, place)),
        ..pin(&format!(r"\\files03\{name}"), None, None)
    });
    say(&drives, PinSource::Explorer, Ok(vec![]));
    say(&drives, PinSource::Clover, Ok(entries.into()));
    f.look();
    let top = |f: &mut Fixture, id: &'static str| f.cx.debug_bounds(id).expect(id).top();
    let ids = [
        "nav.pinned:work",
        "nav.pinned:zulu",
        "nav.pinned.group:Work",
        "nav.pinned.group:Work \u{203A} Old",
        "nav.pinned:lima",
        "nav.pinned.group:Work#3",
        "nav.pinned.group:Archive",
    ];
    let tops = ids.map(|id| top(&mut f, id));
    assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
    // Each of the two opens for itself.
    f.press("nav.pinned.group:Work#3", MouseButton::Left);
    assert!(f.shows("nav.pinned:echo") && !f.shows("nav.pinned:alpha"));
    f.press("nav.pinned.group:Work", MouseButton::Left);
    assert!(top(&mut f, "nav.pinned:alpha") < top(&mut f, "nav.pinned.group:Work \u{203A} Old"));
}

/// "My bookmarks are missing" has to be explained by the log and by what "Copy diagnostic info" copies.
#[gpui::test]
fn diagnostics_say_why_there_are_no_pins(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let text = |f: &mut Fixture| {
        f.cx.update(|_, cx| Shared::of(cx).places.read(cx).diagnostics())
    };
    f.set_pinned(r"\\files02\acme", false);
    assert_eq!(
        text(&mut f),
        "Pins of Bex: 1, and 1 hidden\n\
         Pins of Explorer: 4, 1 also Bex's own, as a test says\n\
         Pins of Clover: 4, 1 earlier in Explorer's list, 1 hidden, 1 no folders, as a test says\n"
    );
    let not_there = Error::new(ErrorKind::NotFound).with_text("it isn't there");
    say(&drives, PinSource::Clover, Err(not_there));
    say(&drives, PinSource::Explorer, Err(Error::other("in use")));
    f.look();
    assert_eq!(
        text(&mut f),
        "Pins of Bex: 1, and 0 hidden\n\
         Pins of Explorer: 4, 1 also Bex's own, can't be read, Other: in use\n\
         Pins of Clover: 0, it isn't there\n"
    );
}

#[gpui::test]
fn hidden_ones_count_while_somebody_keeps_them(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let hidden = |f: &mut Fixture| f.cx.update(|_, cx| Shared::of(cx).places.read(cx).hidden());
    f.set_pinned(r"\\files02\team", false);
    f.set_pinned(r"C:\work\plans", false);
    assert_eq!(hidden(&mut f), 2);
    say(&drives, PinSource::Clover, Ok(vec![]));
    f.look();
    assert_eq!(hidden(&mut f), 1);
    // It is still remembered.
    say(
        &drives,
        PinSource::Clover,
        Ok(vec![pin(r"\\files02\team", None, None)]),
    );
    f.look();
    assert_eq!(hidden(&mut f), 2);
    assert!(!f.pins().iter().any(|pin| pin.contains("Clover")));
}

#[gpui::test]
fn f5_on_home_asks_for_the_pins(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(Location::Home, None, cx)));
    f.settle();
    say(&drives, PinSource::Clover, Ok(vec![]));
    say(&drives, PinSource::Explorer, Ok(vec![]));
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.refresh(cx)));
    for _ in 0..20 {
        f.settle();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(f.pins(), [r"work C:\work Bex"]);
}

#[gpui::test]
fn a_file_on_a_server_is_left_out_once_that_is_known(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    f.disk.add_dir(&at(r"N:\team"));
    f.disk.add_file(&at(r"N:\team\report.xlsx"), vec![]);
    let bookmark = pin(r"N:\team\report.xlsx", None, None);
    say(&drives, PinSource::Clover, Ok(vec![bookmark]));
    f.look();
    let is_listed = |f: &mut Fixture| f.pins().iter().any(|pin| pin.contains("report"));
    assert!(is_listed(&mut f), "nobody has asked the server");
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(r"N:\team\report.xlsx"), None, cx)));
    for _ in 0..20 {
        f.settle();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!is_listed(&mut f));
    f.look();
    assert!(!is_listed(&mut f), "it stays out");
}

#[gpui::test]
fn many_loose_bookmarks_get_a_row_of_their_own(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    let loose = |count: usize| {
        let pin = |i| pin(&format!(r"\\files03\share{i}"), None, None);
        say(
            &drives,
            PinSource::Clover,
            Ok((0..count).map(pin).collect()),
        );
    };
    loose(10);
    f.look();
    assert!(f.shows("nav.pinned:share9"));
    assert!(!f.shows("nav.pinned.group:Clover bookmarks"));
    loose(11);
    f.look();
    assert!(!f.shows("nav.pinned:share9"), "it is closed at first");
    assert!(
        f.shows("nav.pinned:plans"),
        "Explorer's stay where they are"
    );
    f.press("nav.pinned.group:Clover bookmarks", MouseButton::Left);
    assert!(f.shows("nav.pinned:share9"));
}
