//! From the search box into the results, and what becomes of them.

use bex_core::dir::Change;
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
    // The one in the folder is there already, `deep.txt` was never found, and the last one is not below the folder.
    f.disk.add_file(&at(r"C:\other\report.txt"), vec![]);
    let back = [
        at(r"C:\work\report.txt"),
        at(r"C:\work\sub\deep.txt"),
        at(r"C:\work\sub\old report.txt"),
        at(r"C:\other\report.txt"),
    ];
    f.tab.read_with(&f.cx, |tab, cx| tab.find_again(&back, cx));
    f.until_results(&FOUND);
}
