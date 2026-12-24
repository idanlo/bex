//! Folders that are pinned in File Explorer and bookmarked in Clover, among Bex's own.

use bex_core::{Error, path::LocalPath, testing::Op};
use bex_platform::{OutsidePin, OutsidePins, PinSource};
use bex_workbench::{OpenIn, OverlayStack};

use super::{
    places::{Drives, world},
    *,
};
use crate::{pins, shared::Shared};

fn pin(folder: &str, name: Option<&str>, group: Option<&str>) -> OutsidePin {
    OutsidePin {
        folder: LocalPath::parse(folder).expect("a path"),
        name: name.map(str::to_owned),
        group: group.map(str::to_owned),
    }
}

/// Another program says something else from now on. Bex asks when its window comes to the front.
fn say(drives: &Drives, of: PinSource, pins: Result<Vec<OutsidePin>, Error>) {
    let pins = pins.map(|pins| OutsidePins {
        pins,
        version: None,
    });
    drives.outside.lock().insert(of, pins);
}

impl Fixture {
    fn look(&mut self) {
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

    fn set_pinned(&mut self, folder: &str, pinned: bool) {
        self.cx
            .update(|_, cx| pins::set_pinned(&at(folder), pinned, cx));
        self.settle();
    }
}

/// `C:` is a disk of this PC and `N:` is on a server.
fn some_pins(cx: &mut TestAppContext) -> (Fixture, Drives) {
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
