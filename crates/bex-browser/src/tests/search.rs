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
