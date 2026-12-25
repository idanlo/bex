//! From the search box into the results, and what becomes of them.

use bex_core::{backend::Caps, dir::Change};
use bex_workbench::SearchScope;

use super::*;

fn reports(disk: &MemBackend) {
    for name in ["annual report.txt", "other.txt", "report.txt"] {
        disk.add_file(&at(&format!(r"C:\work\{name}")), vec![]);
    }
    disk.add_file(&at(r"C:\work\sub\old report.txt"), vec![]);
    disk.add_file(&at(r"C:\work\sub\deep.txt"), vec![]);
}

impl Fixture {
    /// Some frames. While the keyboard is in the box, its caret blinks and the window never comes to rest.
    fn frames(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
            self.cx.platform_window().simulate_scheduled_frame();
            self.cx.scheduler().advance_clock(Duration::from_millis(16));
        }
        self.cx.run_until_parked();
    }

    fn press_keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.frames();
    }

    fn type_into_box(&mut self, text: &str) {
        self.press_keys("ctrl-f");
        self.cx.simulate_input(text);
        self.frames();
    }

    fn until_results(&mut self, names: &[&str]) {
        for _ in 0..4000 {
            self.frames();
            let shows = self.tab.read_with(&self.cx, |tab, _| {
                tab.ready().is_some_and(|l| l.is_finished())
            });
            if shows && self.names() == names {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{:?} never becomes {names:?}", self.names());
    }

    fn list_has_keyboard(&mut self) -> bool {
        let tab = self.tab.clone();
        self.cx
            .update(|window, cx| tab.read(cx).focus_handle.is_focused(window))
    }
}

const FOUND: [&str; 3] = ["report.txt", "annual report.txt", "old report.txt"];

#[gpui::test]
fn enter_in_the_box_selects_the_first_result(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    for key in ["enter", "down"] {
        f.type_into_box("report");
        f.until_results(&FOUND);
        assert!(!f.list_has_keyboard() && f.selected().is_empty());
        f.press_keys(key);
        assert!(f.list_has_keyboard());
        assert_eq!(f.selected(), ["report.txt"], "{key}");
        f.press_keys("down");
        assert_eq!(f.selected(), ["annual report.txt"]);
        // From the box it is the first again.
        f.press_keys("ctrl-f");
        f.press_keys(key);
        assert_eq!(f.selected(), ["report.txt"]);
        f.press_keys("escape");
    }
    // F3 stays in the box, and nothing is chosen.
    f.type_into_box("report");
    f.until_results(&FOUND);
    f.press_keys("f3");
    assert!(!f.list_has_keyboard() && f.selected().is_empty());
    // Without a search there is no result.
    f.press_keys("escape escape ctrl-f enter");
    assert!(f.list_has_keyboard());
    assert!(f.selected().is_empty());
}

#[gpui::test]
fn enter_before_there_is_a_result(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    f.type_into_box("deep");
    f.press_keys("enter");
    f.until_results(&["deep.txt"]);
    assert_eq!(f.selected(), ["deep.txt"]);
    f.press_keys("escape");
    // In this folder alone, where the rows are those of the folder until the filter is through.
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| {
            tab.set_search_scope(SearchScope::ThisFolder, window, cx);
        });
    });
    // Nothing is found, and what is looked for next is not chosen by an Enter from before.
    f.type_into_box("nothing like it");
    f.until_results(&[]);
    f.press_keys("enter");
    f.type_into_box("rep");
    f.until_results(&["annual report.txt", "report.txt"]);
    assert!(f.selected().is_empty());
    f.press_keys("escape");
    f.type_into_box("rep");
    f.press_keys("enter");
    f.until_results(&["annual report.txt", "report.txt"]);
    assert_eq!(f.selected(), ["annual report.txt"]);
}

#[gpui::test]
fn what_an_undo_brings_back_is_a_result_again(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    f.type_into_box("report");
    f.until_results(&FOUND);
    let gone = Change::Removed("old report.txt".into(), None);
    f.listing(|listing| listing.dir.apply_in(&at(r"C:\work\sub"), vec![gone]));
    f.until_results(&FOUND[..2]);
    // Those in the folder are there already, `deep.txt` was never found, and the last folder was not searched.
    f.disk.add_file(&at(r"C:\other\report.txt"), vec![]);
    let changed = [r"C:\work", r"C:\work\sub", r"C:\other"].map(at);
    f.tab
        .read_with(&f.cx, |tab, cx| tab.find_again(&changed, cx));
    f.until_results(&FOUND);
    // A rename that was undone: one name goes and another comes.
    let from = at(r"C:\work\sub\old report.txt");
    let to = at(r"C:\work\sub\my report.txt");
    f.disk.rename(&from, &to, false).expect("renamed");
    f.tab
        .read_with(&f.cx, |tab, cx| tab.find_again(&changed, cx));
    f.until_results(&[FOUND[0], FOUND[1], "my report.txt"]);
}

#[gpui::test]
fn back_from_a_result_leads_to_the_results(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    f.click(2, Modifiers::none());
    let chosen = f.selected();
    f.type_into_box("report");
    f.until_results(&FOUND);
    f.press_keys("enter");
    let tab = f.tab.clone();
    f.cx.update(|_, cx| {
        tab.update(cx, |tab, cx| {
            tab.go(at(r"C:\work\sub"), Some("old report.txt".into()), cx);
        });
    });
    f.loaded();
    assert_eq!(f.selected(), ["old report.txt"]);
    let box_text = |f: &mut Fixture| f.tab.read_with(&f.cx, |tab, cx| tab.search_text(cx));
    assert_eq!(box_text(&mut f), None);
    f.navigate(NavigateTo::Back);
    assert_eq!(f.place(), r"C:\work");
    assert_eq!(box_text(&mut f).as_deref(), Some("report"));
    f.until_results(&FOUND);
    // Forward and back again, and then the folder with what was selected before the search.
    f.navigate(NavigateTo::Forward);
    assert_eq!((f.place(), box_text(&mut f)), (r"C:\work\sub".into(), None));
    f.navigate(NavigateTo::Back);
    f.until_results(&FOUND);
    f.press_keys("escape");
    f.loaded();
    assert_eq!(f.names().len(), 4);
    assert_eq!(f.selected(), chosen);
    // It is not looked for any more.
    f.navigate(NavigateTo::Forward);
    f.navigate(NavigateTo::Back);
    assert_eq!(box_text(&mut f), None);
    assert_eq!(f.names().len(), 4);
}

/// The search that Back starts again begins before the folder has said that its drive has a Recycle Bin.
#[gpui::test]
fn a_result_goes_to_the_bin_after_back(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        reports(disk);
        disk.set_caps(Caps {
            recycle_bin: true,
            ..disk.caps()
        });
    });
    f.type_into_box("report");
    f.until_results(&FOUND);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(r"C:\work\sub"), None, cx)));
    f.loaded();
    f.navigate(NavigateTo::Back);
    f.until_results(&FOUND);
    f.click(1, Modifiers::none());
    assert_eq!(f.selected(), ["annual report.txt"]);
    f.press_keys("delete");
    assert!(
        f.cx.debug_bounds("dialog.delete").is_none(),
        "it can be undone, so nobody asks"
    );
}

impl Fixture {
    /// What the list shows, also when it answers to nothing.
    fn shown_names(&mut self) -> Vec<String> {
        self.tab.read_with(&self.cx, |tab, _| {
            let snapshot = &tab.shown().expect("a list").snapshot;
            let rows = snapshot.rows(0..snapshot.len());
            rows.map(|item| item.name.display().into_owned()).collect()
        })
    }

    fn keeps_names(&mut self) -> bool {
        self.tab.read_with(&self.cx, |tab, _| {
            tab.results.as_ref().is_some_and(|s| s.keeps_names())
        })
    }

    /// The next letter begins from the start, as after something that Bex has done.
    fn names_are_outdated(&mut self) {
        self.tab
            .read_with(&self.cx, |tab, _| _ = tab.listings().count());
    }
}

#[gpui::test]
fn a_letter_does_not_read_again(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    let before = f.disk.calls(Op::List);
    // So that all of them are typed while the one walk goes on.
    let gate = f.disk.stall(Op::List, 1);
    f.type_into_box("r");
    f.cx.simulate_input("ep");
    f.frames();
    f.cx.simulate_input("ort");
    f.frames();
    gate.wait();
    drop(gate);
    f.until_results(&FOUND);
    assert_eq!(f.disk.calls(Op::List) - before, 1, "`sub`, once");
}

#[gpui::test]
fn rows_that_only_stay_answer_to_nothing(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        reports(disk);
        disk.add_file(&at(r"C:\work\sub\old thing.txt"), vec![]);
    });
    f.type_into_box("old");
    f.until_results(&["old report.txt", "old thing.txt"]);
    f.names_are_outdated();
    let gate = f.disk.stall(Op::List, 1);
    f.cx.simulate_input(" r");
    for _ in 0..100 {
        f.frames();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        f.shown_names(),
        ["old report.txt"],
        "what has the new text stays, and longer than a tenth of a second"
    );
    let row = f.cx.debug_bounds("files.row:0").expect("a row").center();
    f.cx.simulate_click(row, Modifiers::none());
    f.frames();
    f.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    f.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
    f.press_keys("shift-delete enter");
    assert_eq!(f.place(), r"C:\work");
    assert!(f.cx.debug_bounds("dialog.delete").is_none());
    f.tab.read_with(&f.cx, |tab, cx| {
        assert!(tab.selection(cx).items().is_empty() && tab.sources(cx).is_empty());
        assert!(tab.changeable().is_none() && tab.status(cx).is_empty());
    });
    drop(gate);
    f.until_results(&["old report.txt"]);
    assert!(f.disk.stat(&at(r"C:\work\sub\old report.txt")).is_ok());
    // It is a result now, and what was pressed is about that one.
    f.press_keys("ctrl-f enter");
    assert_eq!(f.selected(), ["old report.txt"]);
}

#[gpui::test]
fn says_that_it_searches_when_no_row_can_stay(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    f.type_into_box("old");
    f.until_results(&["old report.txt"]);
    f.names_are_outdated();
    let gate = f.disk.stall(Op::List, 1);
    f.cx.simulate_input("x");
    for _ in 0..20 {
        f.frames();
    }
    assert!(f.shown_names().is_empty());
    let says = |f: &mut Fixture| {
        f.tab.read_with(&f.cx, |tab, cx| {
            let listing = tab.ready().expect("the results");
            let message = crate::messages::message(listing, tab.slow, tab.search.as_deref(), cx);
            message.map(|message| message.text)
        })
    };
    assert_eq!(says(&mut f).as_deref(), Some("Searching “work”\u{2026}"));
    drop(gate);
    f.until_results(&[]);
    assert_eq!(says(&mut f).as_deref(), Some("No items match “oldx”."));
}

/// Nobody tells about the folders below, so names that are older than a second are compared with the disk.
#[gpui::test]
fn the_next_letter_sees_what_others_have_done(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    f.type_into_box("rep");
    f.until_results(&FOUND);
    std::thread::sleep(Duration::from_millis(1100));
    let old = at(r"C:\work\sub\old report.txt");
    let renamed = at(r"C:\work\sub\older report.txt");
    f.disk.rename(&old, &renamed, false).expect("renamed");
    f.disk.add_file(&at(r"C:\work\sub\report 2.txt"), vec![]);
    f.cx.simulate_input("o");
    let now = [
        "report.txt",
        "annual report.txt",
        "older report.txt",
        "report 2.txt",
    ];
    for _ in 0..4000 {
        f.frames();
        let done = f.tab.read_with(&f.cx, |tab, _| {
            tab.ready().is_some_and(|listing| listing.is_finished())
        });
        let mut names = f.names();
        names.sort();
        let mut right = now.map(str::to_owned);
        right.sort();
        if done && names == right {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("{:?}", f.names());
}

/// On a server one walk can take minutes, and what it has read first is old by then.
#[gpui::test]
fn a_letter_does_not_trust_a_walk_that_takes_long(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        reports(disk);
        disk.add_dir(&at(r"C:\work\slow"));
    });
    let until = |f: &mut Fixture, right: &[&str]| {
        for _ in 0..4000 {
            f.frames();
            let done = f.tab.read_with(&f.cx, |tab, _| {
                tab.ready().is_some_and(|listing| listing.is_finished())
            });
            let mut names = f.shown_names();
            names.sort();
            if done && names == right {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{:?}", f.shown_names());
    };
    // One folder doesn't answer.
    let gate = f.disk.stall(Op::List, 1);
    f.type_into_box("rep");
    gate.wait();
    std::thread::sleep(Duration::from_millis(3100));
    f.disk.add_file(&at(r"C:\work\slow\report 2.txt"), vec![]);
    f.disk.add_file(&at(r"C:\work\sub\report 3.txt"), vec![]);
    let calls = f.disk.calls(Op::List);
    f.cx.simulate_input("o");
    let now = [
        "annual report.txt",
        "old report.txt",
        "report 2.txt",
        "report 3.txt",
        "report.txt",
    ];
    until(&mut f, &now);
    assert!(f.disk.calls(Op::List) > calls, "it was read again");
    drop(gate);
    until(&mut f, &now);
}

#[gpui::test]
fn the_next_letter_sees_what_bex_has_done(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    f.type_into_box("rep");
    f.until_results(&FOUND);
    f.press_keys("down down down shift-delete shift-tab enter");
    f.until_results(&FOUND[..2]);
    f.press_keys("ctrl-f end");
    f.cx.simulate_input("o");
    f.until_results(&FOUND[..2]);
}

#[gpui::test]
fn names_go_with_the_search_and_after_a_while(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        reports(disk);
        disk.add_dir(&at(r"C:\other"));
        for deep in 1..20 {
            let path = format!(r"C:\work\sub{}", r"\more".repeat(deep));
            disk.add_dir(&at(&path));
        }
    });
    f.type_into_box("report");
    f.until_results(&FOUND);
    assert!(f.keeps_names());
    f.cx.scheduler().advance_clock(Duration::from_secs(50));
    f.frames();
    assert!(f.keeps_names());
    f.cx.scheduler().advance_clock(Duration::from_secs(11));
    f.frames();
    assert!(!f.keeps_names(), "nobody has typed for a minute");
    assert_eq!(f.names(), FOUND, "the results stay");
    f.press_keys("backspace");
    f.until_results(&FOUND);
    assert!(f.keeps_names());
    f.press_keys("escape");
    assert!(!f.keeps_names());

    // Going on to a folder ends a walk that is still running.
    let gate = f.disk.stall(Op::List, 1);
    f.type_into_box("report");
    gate.wait();
    let calls = f.disk.calls(Op::List);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(r"C:\other"), None, cx)));
    f.frames();
    drop(gate);
    f.loaded();
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        f.disk.calls(Op::List) <= calls + 2,
        "no more than was asked for"
    );
}

/// Stop means the reading too, and not only what is shown of it.
#[gpui::test]
fn stop_ends_the_walk(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        reports(disk);
        for deep in 1..20 {
            let path = format!(r"C:\work\sub{}", r"\more".repeat(deep));
            disk.add_dir(&at(&path));
        }
    });
    let gate = f.disk.stall(Op::List, 3);
    f.type_into_box("report");
    gate.wait();
    let tab = f.tab.clone();
    let stopped =
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.stop_loading(cx)));
    assert!(stopped && !f.keeps_names());
    let calls = f.disk.calls(Op::List);
    drop(gate);
    std::thread::sleep(Duration::from_millis(50));
    assert!(f.disk.calls(Op::List) <= calls + 1);
}

#[gpui::test]
fn hidden_items_are_read_when_they_are_asked_for(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        reports(disk);
        disk.add_file(&at(r"C:\work\secret\report 3.txt"), vec![]);
        disk.edit(&at(r"C:\work\secret"), |entry| entry.attrs = Attrs::HIDDEN);
    });
    f.type_into_box("report");
    f.until_results(&FOUND);
    let show = |f: &mut Fixture, show: bool| {
        f.cx.update(|_, cx| {
            AppSettings::store(cx).update(|settings| settings.show_hidden = show);
        });
        let tab = f.tab.clone();
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.settings_changed(cx)));
    };
    show(&mut f, true);
    for _ in 0..4000 {
        f.frames();
        if f.names().contains(&"report 3.txt".to_owned()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(f.names().contains(&"report 3.txt".to_owned()));
    show(&mut f, false);
    f.until_results(&FOUND);
}

impl Fixture {
    /// Searches for `rep`, and then for `repo` with names that are compared with the disk. Its reading waits at the
    /// gate.
    fn comparing(&mut self) -> bex_core::testing::Gate {
        self.type_into_box("rep");
        self.until_results(&FOUND);
        std::thread::sleep(Duration::from_millis(1100));
        let gate = self.disk.stall(Op::List, 1);
        self.cx.simulate_input("o");
        gate.wait();
        self.until_shown(&FOUND);
        gate
    }

    fn until_shown(&mut self, names: &[&str]) {
        for _ in 0..4000 {
            self.frames();
            if self.shown_names() == names {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("{:?} never becomes {names:?}", self.shown_names());
    }

    /// As a job of Bex tells it when it is done.
    fn bex_changes(&mut self, changes: Vec<Change>) {
        let sub = at(r"C:\work\sub");
        self.tab.read_with(&self.cx, |tab, _| {
            tab.changed_in(std::slice::from_ref(&sub));
            for listing in tab.listings() {
                listing.dir.apply_in(&sub, changes.clone());
            }
        });
    }

    fn bex_renames(&mut self, from: &str, to: &str) {
        let sub = at(r"C:\work\sub");
        let place = |name: &str| sub.child(name, Kind::File).expect("a name");
        self.disk
            .rename(&place(from), &place(to), false)
            .expect("renamed");
        let to = self.disk.stat(&place(to)).expect("it is there");
        let from = from.into();
        self.bex_changes(vec![Change::Renamed { from, to }]);
    }
}

#[gpui::test]
fn a_result_renamed_while_it_is_compared_is_there_once(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    let gate = f.comparing();
    f.bex_renames("old report.txt", "new report.txt");
    let now = [FOUND[0], FOUND[1], "new report.txt"];
    f.until_shown(&now);
    drop(gate);
    f.until_results(&now);
    std::thread::sleep(Duration::from_millis(50));
    f.until_results(&now);
}

#[gpui::test]
fn a_name_that_nobody_would_find_stays_until_the_next_letter(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    let gate = f.comparing();
    f.bex_renames("old report.txt", "x.txt");
    let now = [FOUND[0], FOUND[1], "x.txt"];
    f.until_shown(&now);
    drop(gate);
    f.until_results(&now);
    std::thread::sleep(Duration::from_millis(50));
    f.until_results(&now);
    f.cx.simulate_input("r");
    f.until_results(&FOUND[..2]);
}

#[gpui::test]
fn an_undo_while_names_are_compared_is_seen(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", reports);
    let sub = at(r"C:\work\sub");
    // A rename, and what an undo says of itself.
    let gate = f.comparing();
    f.bex_renames("old report.txt", "new report.txt");
    f.until_shown(&[FOUND[0], FOUND[1], "new report.txt"]);
    let old = at(r"C:\work\sub\old report.txt");
    f.disk
        .rename(&at(r"C:\work\sub\new report.txt"), &old, false)
        .expect("undone");
    f.tab.read_with(&f.cx, |tab, cx| {
        tab.changed_in(std::slice::from_ref(&sub));
        tab.find_again(std::slice::from_ref(&sub), cx);
    });
    drop(gate);
    f.until_results(&FOUND);
    f.press_keys("ctrl-f escape escape");

    // Deleted and brought back.
    let gate = f.comparing();
    f.disk.delete(&old).expect("deleted");
    f.bex_changes(vec![Change::Removed("old report.txt".into(), None)]);
    f.until_shown(&FOUND[..2]);
    f.disk.add_file(&old, vec![]);
    f.tab
        .read_with(&f.cx, |tab, _| tab.changed_in(std::slice::from_ref(&sub)));
    drop(gate);
    f.until_results(&FOUND);
}
