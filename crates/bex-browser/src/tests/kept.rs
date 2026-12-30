//! The folders a tab has left come from memory, and the selected one is read before it is opened.

use std::time::Duration;

use bex_core::{NameRef, backend::Caps, path::LocalPath, testing::Gate};
use bex_workbench::SearchScope;

use super::{places::world, *};
use crate::{kept, listing::Check};

/// Files `100.txt` to `299.txt`, and a folder `sub` with something in it.
fn many(disk: &MemBackend) {
    disk.add_file(&at(r"C:\work\sub\inside.txt"), vec![]);
    for index in 100..300 {
        disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![0; 10]);
    }
}

impl Fixture {
    pub(super) fn goes(&mut self, place: &str) {
        let (tab, place) = (self.tab.clone(), at(place));
        self.cx
            .update(|_, cx| tab.update(cx, |tab, cx| tab.go(place, None, cx)));
        self.loaded();
        self.compared();
    }

    /// Goes back without waiting for anything.
    pub(super) fn back(&mut self) {
        let tab = self.tab.clone();
        self.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| tab.navigate(NavigateTo::Back, window, cx));
        });
    }

    /// Selects a row as an arrow key does, without letting any time pass.
    fn choose(&mut self, row: usize) {
        self.tab.update(&mut self.cx, |tab, cx| {
            tab.change_selection(cx, |selection, snapshot| selection.select(snapshot, row));
        });
    }

    /// Whether the question of Delete is open.
    fn asks(&mut self) -> bool {
        self.settle();
        self.cx.debug_bounds("dialog.delete").is_some()
    }

    fn compared(&mut self) {
        // Not `until`: while the waiting bar moves, the window doesn't come to rest.
        for _ in 0..4000 {
            self.wait(0);
            let done = self.tab.read_with(&self.cx, |tab, _| {
                let listing = tab.listing.as_ref();
                listing.is_none_or(|listing| listing.check == Check::Done)
            });
            if done {
                return self.settle();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the list is never compared with its folder");
    }

    pub(super) fn top(&mut self) -> Pixels {
        self.listing(|listing| listing.scroll.0.borrow().base_handle.offset().y)
    }

    /// Lets time pass while something moves on the screen, so that the window never comes to rest.
    fn wait(&mut self, time: u64) {
        self.cx
            .scheduler()
            .advance_clock(Duration::from_millis(time));
        self.cx.run_until_parked();
        self.cx.platform_window().simulate_scheduled_frame();
        self.cx.run_until_parked();
    }

    fn kept(&mut self) -> Vec<String> {
        self.tab.read_with(&self.cx, |tab, _| {
            let kept = tab.shelf.iter();
            kept.map(|listing| listing.location().to_string()).collect()
        })
    }

    fn is_there(&mut self, file: &str) -> bool {
        self.disk.stat(&at(file)).is_ok()
    }

    fn moves(&mut self, from: &str, to: &str) {
        self.disk
            .rename(&at(from), &at(to), false)
            .expect("somebody renames it");
    }

    fn removes(&mut self, file: &str) {
        self.disk.delete(&at(file)).expect("somebody deletes it");
    }

    /// Long enough for whatever an operation still has to say.
    fn pause(&mut self) {
        for _ in 0..100 {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn editing(&mut self) -> bool {
        self.tab
            .read_with(&self.cx, |tab, _| tab.renaming.is_some())
    }
}

#[gpui::test]
fn back_shows_the_list_as_it_was_and_then_as_it_is(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many);
    f.keys("end up up up");
    let (top, selected) = (f.top(), f.selected());
    assert!(top < px(-1000.));
    f.goes(r"C:\work\sub");
    assert_eq!(f.kept(), [r"C:\work"]);

    f.disk.add_file(&at(r"C:\work\000 new.txt"), vec![]);
    f.removes(r"C:\work\150.txt");
    f.moves(r"C:\work\160.txt", r"C:\work\zz.txt");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    // Before anything has been read or drawn.
    assert_eq!(f.names().len(), 201);
    assert_eq!((f.top(), f.selected()), (top, selected.clone()));
    assert!(f.tab.read_with(&f.cx, |tab, _| tab.ready().is_some()));
    f.settle();
    assert_eq!(f.top(), top, "drawing it moves nothing");
    let row = |f: &mut Fixture| {
        f.listing(|listing| {
            let row = listing.snapshot.find(NameRef::new("290.txt"));
            row.expect("it is there")
        })
    };
    let before = row(&mut f);
    let before = f.row(before).y;

    gate.release();
    f.compared();
    let names = f.names();
    assert_eq!(names.len(), 201);
    assert!(names.contains(&"000 new.txt".to_owned()));
    assert!(!names.contains(&"150.txt".to_owned()));
    assert!(names.contains(&"zz.txt".to_owned()) && !names.contains(&"160.txt".to_owned()));
    let after = row(&mut f);
    let after = f.row(after).y;
    assert!((before - after).abs() < px(0.5), "{before:?} {after:?}");
    assert_eq!(f.selected(), selected);
}

#[gpui::test]
fn up_and_forward_come_from_memory_too(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many);
    f.goes(r"C:\work\sub");
    f.keys("end");
    let gate = f.disk.stall(Op::List, 1);
    let tab = f.tab.clone();
    let navigate = |f: &mut Fixture, to| {
        let tab = tab.clone();
        f.cx.update(|window, cx| tab.update(cx, |tab, cx| tab.navigate(to, window, cx)));
    };
    navigate(&mut f, NavigateTo::Up);
    assert_eq!(f.names().len(), 201);
    assert_eq!(f.selected(), ["sub"], "the folder one came out of");
    gate.release();
    f.compared();
    f.navigate(NavigateTo::Back);
    f.compared();
    let gate = f.disk.stall(Op::List, 1);
    navigate(&mut f, NavigateTo::Forward);
    assert_eq!(f.names().len(), 201);
    gate.release();
    f.compared();
    assert_eq!(f.selected(), ["sub"]);
}

/// A folder that was made since is what Up has to select, and the old list doesn't have it.
#[gpui::test]
fn what_is_newer_than_the_list_is_selected_when_it_comes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many);
    f.goes(r"C:\work\sub");
    f.disk.add_file(&at(r"C:\work\later\x.txt"), vec![]);
    f.goes(r"C:\work\later");
    f.navigate(NavigateTo::Up);
    f.compared();
    assert_eq!(f.selected(), ["later"]);
}

/// Goes to `sub` and back to a list that is not compared until the gate opens. `meanwhile`: what somebody else does.
fn back_to_an_old_list(f: &mut Fixture, meanwhile: impl FnOnce(&mut Fixture)) -> Gate {
    f.goes(r"C:\work\sub");
    meanwhile(f);
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    f.settle();
    assert_eq!(f.listing(|listing| listing.check), Check::Running);
    gate
}

#[gpui::test]
fn delete_waits_until_the_list_is_right(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    assert_eq!(f.selected(), ["a.txt"]);
    // Gone.
    let gate = back_to_an_old_list(&mut f, |f| f.removes(r"C:\work\a.txt"));
    assert_eq!(f.selected(), ["a.txt"]);
    f.keys("shift-delete");
    assert!(!f.asks());
    gate.release();
    f.compared();
    f.pause();
    assert!(!f.asks(), "there is nothing to ask about");
    // As it was.
    f.click(2, Modifiers::none());
    assert_eq!(f.selected(), ["b.txt"]);
    let gate = back_to_an_old_list(&mut f, |_| {});
    f.keys("shift-delete");
    assert!(!f.asks());
    gate.release();
    f.compared();
    f.pause();
    assert!(f.asks());
    f.push("dialog.primary");
    f.until("it is gone", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.snapshot.find(NameRef::new("b.txt")).is_none()
    });
    assert_eq!(f.names().len(), 10, "and nothing else");
}

/// The file that the person saw isn't there any more, and another one has its name.
#[gpui::test]
fn another_file_of_the_same_name_is_asked_about(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.set_caps(Caps {
            recycle_bin: true,
            ..disk.caps()
        });
    });
    let replace = |f: &mut Fixture| {
        f.removes(r"C:\work\a.txt");
        f.disk.add_file(&at(r"C:\work\a.txt"), vec![7; 5555]);
    };
    for keys in ["shift-delete", "delete"] {
        f.click(2, Modifiers::none());
        assert_eq!(f.selected(), ["a.txt"]);
        let gate = back_to_an_old_list(&mut f, replace);
        f.keys(keys);
        assert!(!f.asks());
        gate.release();
        f.compared();
        f.pause();
        assert!(f.asks(), "{keys}: also where the bin needs no question");
        assert!(f.is_there(r"C:\work\a.txt"));
        let size = f.listing(|listing| listing.snapshot.row(2).and_then(|item| item.size));
        assert_eq!(size, Some(5555), "the new one is on the screen");
        f.keys("escape");
        f.pause();
        assert!(f.is_there(r"C:\work\a.txt"));
        f.disk.add_file(&at(r"C:\work\a.txt"), vec![1; 10]);
        f.tab.update(&mut f.cx, |tab, cx| tab.refresh(cx));
        f.pause();
    }
    // As it was seen, the bin needs no question.
    f.click(3, Modifiers::none());
    let gate = back_to_an_old_list(&mut f, |_| {});
    f.keys("delete");
    assert!(f.tab.read_with(&f.cx, |tab, _| tab.leaving.is_none()));
    gate.release();
    f.until("it is on its way to the bin", |tab| tab.leaving.is_some());
    assert!(!f.asks());
}

/// The row has changed under the hands of whoever presses Delete.
#[gpui::test]
fn right_after_the_list_was_corrected_delete_asks(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.set_caps(Caps {
            recycle_bin: true,
            ..disk.caps()
        });
    });
    let replace = |f: &mut Fixture| {
        f.removes(r"C:\work\a.txt");
        f.disk.add_file(&at(r"C:\work\a.txt"), vec![7; 5555]);
    };
    for (wait, asks) in [(900, true), (1100, false)] {
        f.click(2, Modifiers::none());
        let gate = back_to_an_old_list(&mut f, replace);
        gate.release();
        f.compared();
        f.wait(wait);
        assert_eq!(f.selected(), ["a.txt"]);
        f.keys("delete");
        assert_eq!(f.asks(), asks);
        f.keys("escape");
        f.pause();
        f.disk.add_file(&at(r"C:\work\a.txt"), vec![1; 10]);
        f.tab.update(&mut f.cx, |tab, cx| tab.refresh(cx));
        f.pause();
    }
}

#[gpui::test]
fn a_delete_that_waits_is_taken_back(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    let gate = back_to_an_old_list(&mut f, |_| {});
    f.keys("delete down");
    gate.release();
    f.compared();
    f.pause();
    assert_eq!(f.selected(), ["b.txt"], "something else was selected");
    assert_eq!(f.names().len(), 12);

    let gate = back_to_an_old_list(&mut f, |_| {});
    f.keys("delete");
    f.goes(r"C:\work\sub");
    gate.release();
    f.back();
    f.compared();
    f.pause();
    assert_eq!(f.names().len(), 12, "the folder was left");
}

#[gpui::test]
fn a_new_name_is_never_deleted_unseen(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    f.click(3, ctrl()); // a.txt and b.txt
    f.goes(r"C:\work\sub");
    f.moves(r"C:\work\a.txt", r"C:\work\precious.txt");
    f.back();
    f.compared();
    assert_eq!(
        f.selected(),
        ["b.txt"],
        "what has another name isn't selected any more"
    );
    // The same at once, under the old name.
    f.click(3, Modifiers::none());
    assert_eq!(f.selected(), ["c.txt"]);
    let gate = back_to_an_old_list(&mut f, |f| {
        f.moves(r"C:\work\c.txt", r"C:\work\precious 2.txt");
    });
    assert_eq!(f.selected(), ["c.txt"]);
    f.keys("shift-delete");
    gate.release();
    f.compared();
    f.pause();
    assert!(!f.asks());
    assert!(f.is_there(r"C:\work\precious.txt"));
    assert!(f.is_there(r"C:\work\precious 2.txt"));
}

/// The first reading ends, and before the window has looked at it, the folder is read once more.
#[gpui::test]
fn a_new_name_is_seen_in_the_first_of_two_readings(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    f.goes(r"C:\work\sub");
    f.moves(r"C:\work\a.txt", r"C:\work\precious.txt");
    f.back();
    let dir = f.listing(|listing| listing.dir.clone());
    let is_read = || dir.snapshot().find(NameRef::new("precious.txt")).is_some();
    for _ in 0..2000 {
        if is_read() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(is_read());
    f.tab.update(&mut f.cx, |tab, cx| tab.refresh(cx));
    f.compared();
    assert_eq!(f.selected(), Vec::<String>::new());
}

/// The person knows the name that they have just given.
#[gpui::test]
fn an_own_new_name_stays_selected(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    let gate = back_to_an_old_list(&mut f, |_| {});
    f.keys("f2 ctrl-a");
    f.cx.simulate_input("mine.txt");
    f.keys("enter");
    f.pause();
    assert!(f.is_there(r"C:\work\mine.txt"));
    gate.release();
    f.compared();
    f.pause();
    assert_eq!(f.selected(), ["mine.txt"]);
}

#[gpui::test]
fn a_filter_on_its_way_does_not_stay_in_the_folder(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| {
            tab.set_search_scope(SearchScope::ThisFolder, window, cx);
            tab.search(Some("a"), window, cx);
            tab.go(at(r"C:\work\sub"), None, cx);
        });
    });
    f.loaded();
    f.compared();
    assert_eq!(f.kept(), [r"C:\work"]);
    f.goes(r"C:\work");
    f.pause();
    assert_eq!(f.names().len(), 12);
    // Nor on the way back within the same moment.
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| {
            tab.search(Some("a"), window, cx);
            tab.go(at(r"C:\work\sub"), None, cx);
            tab.go(at(r"C:\work"), None, cx);
        });
    });
    f.loaded();
    f.compared();
    f.pause();
    assert_eq!(f.names().len(), 12);
}

#[gpui::test]
fn a_reading_that_was_planned_ends_with_the_visit(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let dir = f.listing(|listing| listing.dir.clone());
    dir.notice(vec![bex_core::dir::Notice::Rescan]);
    f.goes(r"C:\work\sub");
    let reads = f.disk.calls(Op::List);
    std::thread::sleep(Duration::from_millis(900));
    f.pause();
    assert_eq!(f.disk.calls(Op::List), reads);
}

/// The folder one came out of is newer than the list, so its selection waits. The wheel doesn't.
#[gpui::test]
fn who_scrolls_meanwhile_stays_there(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many);
    f.goes(r"C:\work\sub");
    f.disk.add_file(&at(r"C:\work\later\x.txt"), vec![]);
    f.goes(r"C:\work\later");
    let gate = f.disk.stall(Op::List, 1);
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| tab.navigate(NavigateTo::Up, window, cx));
    });
    f.settle();
    let handle = f.listing(|listing| listing.scroll.0.borrow().base_handle.clone());
    handle.set_offset(gpui::point(px(0.), px(-2000.)));
    f.settle();
    let row = f.listing(|list| list.lines.height);
    gate.release();
    f.compared();
    assert_eq!(f.selected(), ["later"]);
    assert_eq!(f.top(), px(-2000.) - row, "one row more is above it");
}

#[gpui::test]
fn an_edit_ends_when_its_item_is_gone(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    f.goes(r"C:\work\sub");
    f.removes(r"C:\work\a.txt");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    f.settle();
    f.keys("f2");
    assert!(f.editing());
    gate.release();
    f.compared();
    f.settle();
    assert!(!f.editing());
    f.keys("down");
    assert_eq!(f.selected().len(), 1, "the list has the keyboard again");
}

#[gpui::test]
fn a_name_that_is_typed_goes_to_no_other_file(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    f.goes(r"C:\work\sub");
    f.moves(r"C:\work\a.txt", r"C:\work\other.txt");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    f.settle();
    f.keys("f2 ctrl-a");
    f.cx.simulate_input("mine.txt");
    f.keys("enter");
    f.pause();
    gate.release();
    f.pause();
    assert!(f.is_there(r"C:\work\other.txt"));
    assert!(!f.is_there(r"C:\work\mine.txt"));
}

/// What a drag takes along are the names on the screen when it begins, and that is after the list is right.
#[gpui::test]
fn a_drag_takes_what_is_on_the_screen(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    f.click(3, ctrl());
    f.goes(r"C:\work\sub");
    f.moves(r"C:\work\a.txt", r"C:\work\precious.txt");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    let taken = |f: &mut Fixture| -> Vec<String> {
        f.tab.read_with(&f.cx, |tab, cx| {
            let sources = tab.sources(cx).into_iter();
            sources.map(|source| source.at.to_string()).collect()
        })
    };
    assert_eq!(taken(&mut f), [r"C:\work\a.txt", r"C:\work\b.txt"]);
    f.settle();
    // The button is down and the pointer moves, but a file could be another one by now.
    let from = f.row(3);
    let move_to = |f: &mut Fixture, x: f32| {
        let to = from + gpui::point(px(x), px(0.));
        f.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        f.settle();
        f.tab.read_with(&f.cx, |tab, _| tab.pointer.press.is_some())
    };
    f.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    assert!(move_to(&mut f, 20.), "it waits");
    // Also when the person has stopped the look at the folder: then it starts once more.
    let again = f.disk.stall(Op::List, 1);
    f.tab
        .update(&mut f.cx, |tab, _| tab.listing.as_mut().unwrap().stop());
    assert!(move_to(&mut f, 25.), "it still waits");
    assert_eq!(f.listing(|listing| listing.check), Check::Running);
    again.release();
    gate.release();
    f.compared();
    assert_eq!(taken(&mut f), [r"C:\work\b.txt"]);
    assert!(!move_to(&mut f, 30.), "Windows has it now");
}

/// The button comes up while the drag still waits for the list: that is no click on the item, so no name opens and the
/// other selected items stay selected.
#[gpui::test]
fn a_drag_that_had_to_wait_is_no_click(cx: &mut TestAppContext) {
    for others in [false, true] {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.click(2, Modifiers::none());
        if others {
            f.click(3, ctrl());
        }
        // The first click after the window came to the front never renames.
        f.cx.executor().advance_clock(Duration::from_secs(1));
        f.goes(r"C:\work\sub");
        let gate = f.disk.stall(Op::List, 1);
        f.back();
        f.settle();
        // On the name: there a second click renames.
        f.tab.update_in(&mut f.cx, |tab, window, cx| {
            window.focus(&tab.focus_handle, cx)
        });
        let from = f.row(2) + gpui::point(px(24.), px(0.));
        let to = from + gpui::point(px(20.), px(0.));
        f.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        f.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        f.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        f.settle();
        f.cx.executor().advance_clock(Duration::from_secs(1));
        f.settle();
        let selected = f.listing(|listing| listing.selection.len());
        assert!(f.tab.read_with(&f.cx, |tab, _| tab.renaming.is_none()));
        assert_eq!(selected, if others { 2 } else { 1 });
        gate.release();
        f.compared();
    }
}

#[gpui::test]
fn undo_while_the_list_is_corrected(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    f.keys("f2 ctrl-a");
    f.cx.simulate_input("new.txt");
    f.keys("enter");
    f.until("it has the new name", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        tab.renaming.is_none() && listing.snapshot.find(NameRef::new("new.txt")).is_some()
    });
    f.goes(r"C:\work\sub");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    f.settle();
    f.keys("ctrl-z");
    f.pause();
    gate.release();
    f.until("the old name is back", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.check == Check::Done
            && listing.snapshot.find(NameRef::new("a.txt")).is_some()
            && listing.snapshot.find(NameRef::new("new.txt")).is_none()
    });
    assert_eq!(f.names().len(), 12);
}

#[gpui::test]
fn a_folder_that_was_removed_says_so(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work\Zoo", |disk| {
        small(disk);
        disk.add_file(&at(r"C:\work\Zoo\lion.txt"), vec![]);
    });
    f.goes(r"C:\work");
    f.removes(r"C:\work\Zoo\lion.txt");
    f.removes(r"C:\work\Zoo");
    f.back();
    f.compared();
    let message = f.tab.read_with(&f.cx, |tab, cx| {
        let listing = tab.listing.as_ref().expect("a folder");
        crate::messages::message(listing, tab.slow, None, cx).map(|message| message.text)
    });
    assert_eq!(
        message.as_deref(),
        Some("\u{201C}Zoo\u{201D} isn't here any more.")
    );
    assert!(f.names().is_empty() && f.selected().is_empty());
}

#[gpui::test]
fn a_slow_server_is_waited_for_in_sight(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"\\files01\team", |disk| {
        disk.add_file(&at(r"\\files01\team\sub\x.txt"), vec![]);
        disk.add_file(&at(r"\\files01\team\plan.txt"), vec![]);
    });
    f.goes(r"\\files01\team\sub");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    f.settle();
    assert_eq!(f.names(), ["sub", "plan.txt"]);
    assert!(f.cx.debug_bounds("files.loading").is_none());
    f.wait(301);
    assert!(f.cx.debug_bounds("files.loading").is_some());
    assert_eq!(f.names().len(), 2, "the rows stay");
    f.wait(4800);
    assert_eq!(
        f.status(),
        ["2 items, still waiting for \\\\files01\u{2026}"]
    );
    gate.release();
    f.compared();
    f.settle();
    assert!(f.cx.debug_bounds("files.loading").is_none());
    assert_eq!(f.status(), ["2 items"]);
}

/// Esc ends the wait for a server that doesn't answer, and the old list stays an old one.
#[gpui::test]
fn esc_stops_the_wait_for_a_slow_server(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"\\files01\team", |disk| {
        disk.add_file(&at(r"\\files01\team\sub\x.txt"), vec![]);
        disk.add_file(&at(r"\\files01\team\plan.txt"), vec![1; 10]);
    });
    f.click(1, Modifiers::none());
    assert_eq!(f.selected(), ["plan.txt"]);
    let back = |f: &mut Fixture| {
        f.goes(r"\\files01\team\sub");
        let gate = f.disk.stall(Op::List, 1);
        f.back();
        f.wait(0);
        gate
    };
    let check = |f: &mut Fixture| f.listing(|listing| listing.check);

    // Nobody has seen yet that it takes long.
    let gate = back(&mut f);
    f.keys("escape");
    assert_eq!(check(&mut f), Check::Running);
    f.wait(301);
    assert!(f.cx.debug_bounds("files.loading").is_some());
    f.keys("delete escape");
    f.wait(6000);
    assert!(f.cx.debug_bounds("files.loading").is_none());
    assert_eq!(check(&mut f), Check::Stopped);
    assert_eq!(f.status()[0], "2 items");
    assert_eq!(f.selected(), ["plan.txt"], "the rows stay as they were");

    // The late answer is nobody's any more. The Delete was taken back.
    gate.release();
    f.pause();
    assert!(!f.asks());
    assert_eq!(check(&mut f), Check::Stopped);

    // F5 looks again.
    f.disk.add_file(&at(r"\\files01\team\new.txt"), vec![1; 10]);
    f.tab.update(&mut f.cx, |tab, cx| tab.refresh(cx));
    f.compared();
    assert_eq!(f.names().len(), 3);

    // And so does Delete, before it takes a file that nobody has seen.
    let gate = back(&mut f);
    f.wait(301);
    f.keys("escape");
    assert_eq!(check(&mut f), Check::Stopped);
    f.removes(r"\\files01\team\plan.txt");
    f.disk
        .add_file(&at(r"\\files01\team\plan.txt"), vec![7; 5555]);
    gate.release();
    let gate = f.disk.stall(Op::List, 1);
    f.keys("delete");
    assert_eq!(check(&mut f), Check::Running);
    f.wait(301);
    assert!(f.cx.debug_bounds("files.loading").is_some());
    assert!(!f.asks(), "it waits for the folder");
    gate.release();
    f.compared();
    f.pause();
    assert!(f.asks());
    assert!(f.is_there(r"\\files01\team\plan.txt"));
    let size = f.listing(|listing| {
        let row = listing.snapshot.find(NameRef::new("plan.txt"));
        row.and_then(|row| listing.snapshot.row(row)?.size)
    });
    assert_eq!(size, Some(5555), "the new one is on the screen");
}

/// The wait goes on where a search has covered it for a while.
#[gpui::test]
fn after_a_search_the_wait_is_seen_and_can_be_stopped(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.goes(r"C:\work\sub");
    let _gate = f.disk.stall(Op::List, 1);
    f.back();
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| {
            tab.set_search_scope(SearchScope::Subfolders, window, cx);
            tab.search(Some("a"), window, cx);
        });
    });
    f.wait(100);
    f.cx.update(|window, cx| tab.update(cx, |tab, cx| tab.search(None, window, cx)));
    assert_eq!(f.listing(|listing| listing.check), Check::Running);
    f.wait(301);
    assert!(f.cx.debug_bounds("files.loading").is_some());
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| assert!(tab.stop_loading(cx))));
    f.wait(0);
    assert!(f.cx.debug_bounds("files.loading").is_none());
    assert_eq!(f.listing(|listing| listing.check), Check::Stopped);
}

/// What was opened, left and opened again on the way must not get into another list.
#[gpui::test]
fn to_and_fro_while_a_server_is_slow(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many);
    f.goes(r"C:\work\sub");
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    f.settle();
    assert_eq!(f.names().len(), 201);
    let forward = f.tab.clone();
    f.cx.update(|window, cx| {
        forward.update(cx, |tab, cx| tab.navigate(NavigateTo::Forward, window, cx));
    });
    assert_eq!(f.names(), ["inside.txt"]);
    f.back();
    assert_eq!(f.names().len(), 201, "it was never compared, and is kept");
    gate.release();
    f.compared();
    assert_eq!(f.names().len(), 201);
}

#[gpui::test]
fn a_search_does_not_trust_an_old_list(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.goes(r"C:\work\sub");
    f.removes(r"C:\work\a.txt");
    f.disk.add_file(&at(r"C:\work\a new.txt"), vec![]);
    let gate = f.disk.stall(Op::List, 1);
    f.back();
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| {
            tab.set_search_scope(SearchScope::Subfolders, window, cx);
            tab.search(Some("a"), window, cx);
        });
    });
    gate.release();
    f.until("the search is over", |tab| {
        let listing = tab.listing.as_ref().expect("results");
        tab.old.is_none() && listing.tally.is_some() && listing.is_finished()
    });
    assert_eq!(f.names(), ["a new.txt"]);
}

#[gpui::test]
fn a_folder_that_was_left_is_only_memory(cx: &mut TestAppContext) {
    let (mut f, watching, drives) = world(cx, r"C:\work", "CEN", false, |disk| {
        many(disk);
        disk.add_file(&at(r"E:\photos\one.jpg"), vec![]);
        disk.add_file(&at(r"N:\team\two.txt"), vec![]);
        disk.add_dir(&at(r"C:\empty"));
    });
    assert!(watching.is_on(r"C:\work"));
    f.goes(r"C:\work\sub");
    f.pause();
    assert!(!watching.is_on(r"C:\work") && watching.is_on(r"C:\work\sub"));
    let reads = f.disk.calls(Op::List);
    f.cx.scheduler().advance_clock(Duration::from_secs(90));
    f.pause();
    assert_eq!(f.disk.calls(Op::List), reads, "nobody reads it meanwhile");
    f.navigate(NavigateTo::Back);
    f.compared();
    assert!(watching.is_on(r"C:\work"), "it is watched again");
    assert_eq!(f.disk.calls(Op::List), reads + 1, "and read once");

    f.goes(r"C:\empty");
    f.goes(r"E:\photos");
    f.goes(r"N:\team");
    f.goes(r"C:\work\sub");
    assert_eq!(
        f.kept(),
        [r"C:\work", r"E:\photos", r"N:\team"],
        "not the empty one"
    );
    // Another stick in the same drive.
    drives.set("CEN");
    f.settle();
    f.until("the stick is forgotten", |tab| {
        tab.shelf.iter().count() == 1
    });
    assert_eq!(f.kept(), [r"C:\work"]);
}

#[gpui::test]
fn all_tabs_together_keep_so_much(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.goes(r"C:\work\sub");
    let first = f.tab.clone();
    f.keys("ctrl-t");
    f.tab = f.workbench.read_with(&f.cx, |workbench, _| {
        let view = workbench.active_tab().expect("a tab").view();
        view.downcast::<FilesTab>().expect("a files tab")
    });
    f.goes(r"C:\work");
    f.goes(r"C:\work\sub");
    let count =
        |f: &Fixture, tab: &Entity<FilesTab>| tab.read_with(&f.cx, |tab, _| tab.shelf.items());
    let second = f.tab.clone();
    assert_eq!((count(&f, &first), count(&f, &second)), (12, 12));
    f.cx.update(|_, cx| kept::trim(24, cx));
    assert_eq!((count(&f, &first), count(&f, &second)), (12, 12));
    f.cx.update(|_, cx| kept::trim(23, cx));
    assert_eq!(
        (count(&f, &first), count(&f, &second)),
        (0, 12),
        "what was left first goes first"
    );
}

/// A tab in `C:\work` on the disk of the person's profile, with the folders of [`small`].
fn at_home(
    cx: &mut TestAppContext,
    fill: impl FnOnce(&MemBackend),
) -> (Fixture, super::places::Watching, super::places::Drives) {
    let (mut f, watching, drives) = world(cx, r"C:\work", "CD", false, |disk| {
        small(disk);
        disk.add_file(&at(r"C:\work\Zoo\lion.txt"), vec![]);
        fill(disk);
    });
    *drives.profile.lock() = LocalPath::parse(r"C:\Users\sam");
    drives.set("CD");
    f.settle();
    f.pause();
    (f, watching, drives)
}

/// Waits for the thread that looks where the folder is.
fn read_ahead(f: &mut Fixture) -> bool {
    for _ in 0..200 {
        f.settle();
        let ready = f.tab.read_with(&f.cx, |tab, _| {
            let folder = tab.look_ahead.folder();
            folder.is_some_and(|folder| folder.has_answer())
        });
        if ready {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[gpui::test]
fn the_selected_folder_is_read_before_enter(cx: &mut TestAppContext) {
    let (mut f, watching, _) = at_home(cx, |_| {});
    let reads = f.disk.calls(Op::List);
    f.choose(1);
    assert_eq!(f.selected(), ["Zoo"]);
    f.wait(90);
    f.pause();
    assert_eq!(f.disk.calls(Op::List), reads, "not before it has rested");
    f.wait(20);
    assert!(read_ahead(&mut f));
    assert_eq!(f.disk.calls(Op::List), reads + 1);
    assert!(!watching.is_on(r"C:\work\Zoo"), "nobody has opened it");
    f.wait(60);
    let busy = f.tab.read_with(&f.cx, |tab, _| tab.look_ahead.is_waiting());
    assert!(!busy, "nothing goes on once it is read");

    // Something came after it was read, before it was opened.
    f.disk.add_file(&at(r"C:\work\Zoo\zebra.txt"), vec![]);
    let gate = f.disk.stall(Op::List, 1);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(r"C:\work\Zoo"), None, cx)));
    assert_eq!(f.names(), ["lion.txt"], "at once");
    assert!(watching.is_on(r"C:\work\Zoo"));
    gate.release();
    f.compared();
    assert_eq!(f.names(), ["lion.txt", "zebra.txt"]);
}

#[gpui::test]
fn a_held_arrow_key_reads_nothing(cx: &mut TestAppContext) {
    let (mut f, ..) = at_home(cx, |disk| {
        for index in 0..30 {
            disk.add_file(&at(&format!(r"C:\work\folder {index}\x")), vec![]);
        }
    });
    let reads = f.disk.calls(Op::List);
    for row in 0..25 {
        f.choose(row);
        f.wait(30);
        std::thread::sleep(Duration::from_millis(5));
    }
    f.pause();
    assert_eq!(f.disk.calls(Op::List), reads);
    f.wait(100);
    assert!(read_ahead(&mut f));
    assert_eq!(f.disk.calls(Op::List), reads + 1);
    f.keys("down");
    let left = f
        .tab
        .read_with(&f.cx, |tab, _| tab.look_ahead.folder().is_some());
    assert!(!left, "the selection has moved on");
}

#[gpui::test]
fn only_an_ordinary_folder_on_the_own_disk_is_read_ahead(cx: &mut TestAppContext) {
    let (mut f, ..) = at_home(cx, |disk| {
        disk.edit(&at(r"C:\work\Zoo"), |entry| {
            entry.attrs = Attrs::DIRECTORY | Attrs::REPARSE_POINT | Attrs::LINK;
        });
        disk.edit(&at(r"C:\work\sub"), |entry| {
            entry.attrs = Attrs::DIRECTORY | Attrs::CLOUD;
        });
        disk.add_file(&at(r"D:\other\deep\x.txt"), vec![]);
        disk.add_file(&at(r"C:\share\deep\x.txt"), vec![]);
    });
    let nothing = |f: &mut Fixture, row: usize, what: &str| {
        let reads = f.disk.calls(Op::List);
        f.click(row, Modifiers::none());
        f.wait(150);
        f.pause();
        assert_eq!(f.disk.calls(Op::List), reads, "{what}");
    };
    nothing(&mut f, 0, "a folder of a cloud drive");
    nothing(&mut f, 1, "a link");
    nothing(&mut f, 2, "a file");
    f.goes(r"D:\other");
    nothing(&mut f, 0, "a disk that may be asleep");
    f.disk.set_caps(Caps {
        remote: true,
        ..f.disk.caps()
    });
    f.goes(r"C:\share");
    nothing(&mut f, 0, "a server");
}

/// The preview loads a file again only when it is told that something else is there now.
#[gpui::test]
fn a_file_that_was_written_meanwhile_is_told_about(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    let gate = back_to_an_old_list(&mut f, |f| {
        f.removes(r"C:\work\a.txt");
        f.disk.add_file(&at(r"C:\work\a.txt"), vec![7; 5555]);
    });
    let sizes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let told = sizes.clone();
    let tab = f.tab.clone();
    let _listens = f.cx.update(|_, cx| {
        cx.subscribe(&tab, move |tab, event, cx| {
            if matches!(event, bex_workbench::TabEvent::Selection) {
                let selected = tab.read(cx).selection(cx).items();
                told.borrow_mut()
                    .extend(selected.into_iter().map(|item| item.entry.size));
            }
        })
    });
    gate.release();
    f.compared();
    f.pause();
    assert_eq!(*sizes.borrow(), [5555]);
}
