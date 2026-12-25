//! A new name that the disk refuses, or gives to some of the items only: the list shows what the disk has.

use bex_core::{NameRef, error::ErrorKind};
use bex_workbench::SearchScope;

use super::*;
use crate::shared::Shared;

impl Fixture {
    fn new_name(&mut self, name: &str) {
        self.keys("f2 ctrl-a");
        self.cx.simulate_input(name);
        self.keys("enter");
    }

    /// Waits for the question about what couldn't be done.
    fn problem(&mut self) {
        for _ in 0..4000 {
            self.settle();
            if self.cx.debug_bounds("dialog.problem").is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("nobody asks");
    }

    pub(super) fn push(&mut self, button: &'static str) {
        let button = self.cx.debug_bounds(button).expect("the button");
        self.cx
            .simulate_click(button.center(), Modifiers::default());
        self.settle();
    }

    fn renamed(&mut self) {
        self.until("nothing is edited", |tab| tab.renaming.is_none());
        self.rest();
    }

    /// Long enough for everything that is still to come to the list.
    fn rest(&mut self) {
        for _ in 0..100 {
            self.settle();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn gets(&mut self, name: &str) {
        self.until(name, |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.snapshot.find(NameRef::new(name)).is_some()
        });
    }

    fn can_undo(&mut self) -> bool {
        self.cx
            .update(|_, cx| Shared::of(cx).services.ops.undo().is_some())
    }
}

/// F2 on a row that can't be renamed, up to the question.
fn refused(cx: &mut TestAppContext, row: usize, old: &str, new: &str) -> Fixture {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let held = at(&format!(r"C:\work\{old}"));
    f.disk.refuse(&held, Some(ErrorKind::InUse));
    f.click(row, Modifiers::none());
    f.new_name(new);
    f.problem();
    f
}

#[gpui::test]
fn a_file_that_was_skipped_keeps_its_name(cx: &mut TestAppContext) {
    let mut f = refused(cx, 2, "a.txt", "zebra.txt");
    let before = f.names();
    f.push("dialog.secondary");
    f.renamed();
    assert_eq!(f.names(), before);
    assert_eq!(f.selected(), ["a.txt"]);
    assert_eq!(f.focused(), "a.txt");
    assert_eq!(f.status()[1], "1 item selected, 1000 bytes");
    assert!(f.cx.debug_bounds("status.result").is_none());
    assert!(!f.can_undo(), "nothing was renamed");
    f.keys("down");
    assert_eq!(f.selected(), ["b.txt"], "the list has the keyboard");
}

#[gpui::test]
fn a_folder_that_was_skipped_keeps_its_name(cx: &mut TestAppContext) {
    let mut f = refused(cx, 0, "sub", "zebra");
    f.push("dialog.secondary");
    f.renamed();
    assert_eq!(f.names()[..2], ["sub", "Zoo"]);
    assert_eq!(f.selected(), ["sub"]);
}

#[gpui::test]
fn another_case_that_was_skipped_does_not_show(cx: &mut TestAppContext) {
    let mut f = refused(cx, 2, "a.txt", "A.txt");
    f.push("dialog.secondary");
    f.renamed();
    assert_eq!(f.names()[2], "a.txt");
}

#[gpui::test]
fn a_rename_that_was_cancelled_does_not_show(cx: &mut TestAppContext) {
    let mut f = refused(cx, 2, "a.txt", "zebra.txt");
    f.keys("escape");
    f.renamed();
    assert_eq!(f.names()[2], "a.txt");
    assert!(!f.can_undo());
}

#[gpui::test]
fn trying_again_gives_the_new_name(cx: &mut TestAppContext) {
    let mut f = refused(cx, 2, "a.txt", "zebra.txt");
    f.disk.refuse(&at(r"C:\work\a.txt"), None);
    f.push("dialog.primary");
    f.gets("zebra.txt");
    f.renamed();
    assert_eq!(f.names()[2], "zebra.txt", "in its row");
    assert_eq!(f.selected(), ["zebra.txt"]);
    assert!(f.disk.stat(&at(r"C:\work\zebra.txt")).is_ok());
    assert!(f.can_undo());
}

/// The engine takes a free one where the wanted one is taken by something the list can't know of.
#[gpui::test]
fn several_show_the_names_they_got(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.disk.add_file(&at(r"C:\work\photo (1).txt"), vec![0; 5]);
    f.click(2, Modifiers::none());
    f.click(3, shift()); // a.txt and b.txt
    f.new_name("photo.txt");
    f.renamed();
    let selected = f.selected();
    assert_eq!(selected.len(), 2);
    for name in selected {
        let size = f
            .disk
            .stat(&at(&format!(r"C:\work\{name}")))
            .map(|e| e.size);
        assert_eq!(size.ok(), Some(1000), "{name} is somebody else's file");
    }
}

/// Results are in many folders, and nobody watches those.
#[gpui::test]
fn results_that_were_skipped_keep_their_names(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        disk.add_file(&at(r"C:\work\note 1.md"), vec![0; 10]);
        disk.add_file(&at(r"C:\work\sub\note 2.md"), vec![0; 10]);
    });
    let tab = f.tab.clone();
    f.cx.update(|window, cx| {
        tab.update(cx, |tab, cx| {
            tab.set_search_scope(SearchScope::Subfolders, window, cx);
            tab.search(Some("note"), window, cx);
        });
    });
    f.gets("note 2.md");
    f.disk
        .refuse(&at(r"C:\work\sub\note 2.md"), Some(ErrorKind::InUse));
    f.keys("down ctrl-a");
    f.new_name("my note.md");
    f.problem();
    f.push("dialog.secondary");
    f.gets("my note (1).md");
    f.rest();
    assert_eq!(f.names(), ["my note (1).md", "note 2.md"]);
}

/// Esc takes the field away, not the work: a slow server still renames it, and an edit that began since goes on.
#[gpui::test]
fn a_name_that_comes_after_esc_shows(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let slow = f.disk.stall(Op::Rename, 1);
    f.click(2, Modifiers::none());
    f.new_name("zebra.txt");
    slow.wait();
    f.keys("escape");
    f.click(4, Modifiers::none()); // c.txt
    f.keys("f2");
    slow.release();
    f.gets("zebra.txt");
    f.rest();
    assert!(!f.names().contains(&"a.txt".to_owned()));
    let edits = f.tab.read_with(&f.cx, |tab, cx| {
        let field = tab.renaming.as_ref()?.field.read(cx);
        Some(field.text().to_string())
    });
    assert_eq!(edits.as_deref(), Some("c.txt"));
}
