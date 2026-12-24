//! The tab as a whole, in a window, on a disk in memory.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{
    Entry, Location, Scheme, Time,
    backend::Backends,
    testing::{Gate, MemBackend, Op, at},
};
use bex_platform::Services;
use bex_scan::Phase;
use bex_ui::{Theme, ThemeChoice};
use bex_workbench::{
    Command, NavigateTo, OpenIn, TabItem as _, TabRequest, WindowRequest, Workbench, open_window,
};
use gpui::{
    AnyWindowHandle, Entity, Modifiers, TestAppContext, TestBackgroundExecutorExt as _,
    VisualTestContext, px, size,
};

use super::StorageTab;
use crate::{Shared, cache::Cache, picture::Target};

const MB: u64 = 1 << 20;

/// A window with one Storage tab, and the disk it looks at.
struct Fixture {
    cx: VisualTestContext,
    tab: Entity<StorageTab>,
    disk: MemBackend,
}

fn disk() -> MemBackend {
    let disk = MemBackend::new();
    let now = Time::now().unix_seconds().expect("a clock");
    for (path, megabytes, years) in [
        (r"C:\VMs\build.vhdx", 4000, 0),
        (r"C:\VMs\test.vhdx", 2000, 4),
        (r"C:\Users\sam\Videos\walk.mp4", 1500, 2),
        (r"C:\Users\sam\Videos\talk.mp4", 1400, 0),
        (r"C:\Users\sam\report.docx", 50, 0),
        (r"C:\Windows\system.dll", 300, 0),
        (r"C:\pagefile.sys", 900, 0),
    ] {
        let place = at(path);
        disk.add_file(&place, "");
        disk.edit(&place, |entry: &mut Entry| {
            entry.size = megabytes * MB;
            entry.modified = Time::from_unix(now - 60 - years * 366 * 86_400, 0);
        });
    }
    disk
}

impl Fixture {
    fn new(cx: &mut TestAppContext, place: Option<&str>) -> Self {
        Self::on(disk(), cx, place)
    }

    fn on(disk: MemBackend, cx: &mut TestAppContext, place: Option<&str>) -> Self {
        // The scan has a thread of its own.
        cx.executor().allow_parking();
        let backends = Backends::new();
        for scheme in [Scheme::Local, Scheme::S3] {
            let disk = disk.clone();
            backends.register(scheme, move |_, _| Ok(Arc::new(disk.clone())));
        }
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            crate::init(&backends, &Services::fallback(), cx);
        });
        let mut tab = TabRequest::new(crate::KIND);
        tab.location = place.map(at);
        let request = WindowRequest {
            tabs: vec![tab],
            ..WindowRequest::default()
        };
        let opening = cx.update(|cx| open_window(request, cx));
        cx.run_until_parked();
        let window = cx
            .foreground_executor()
            .block_on(opening)
            .expect("the window opens");
        let workbench = window.root(cx).expect("it has a workbench");
        let handle: AnyWindowHandle = window.into();
        let mut cx = VisualTestContext::from_window(handle, cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1440.), px(900.)));
        let tab = tab_of(&workbench, &mut cx);
        let mut fixture = Self { cx, tab, disk };
        fixture.draw();
        fixture
    }

    /// Runs what waits, and draws.
    fn draw(&mut self) {
        for _ in 0..20 {
            self.cx.run_until_parked();
            if !self.cx.platform_window().simulate_scheduled_frame() {
                return;
            }
            self.cx.executor().advance_clock(Duration::from_millis(50));
        }
    }

    /// Waits for the scan, which runs on real threads.
    fn wait(&mut self, what: &str, mut is_so: impl FnMut(&StorageTab, &gpui::App) -> bool) {
        let started = Instant::now();
        loop {
            self.draw();
            if self.cx.read(|cx| is_so(self.tab.read(cx), cx)) {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn finish(&mut self) {
        self.wait("the scan ends", |tab, cx| {
            tab.is_in(&Phase::Done) && tab.board(cx).is_some() && tab.making.is_none()
        });
    }

    fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    fn click(&mut self, id: &'static str) {
        let bounds = self
            .cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} is on screen"));
        self.cx
            .simulate_click(bounds.center(), Modifiers::default());
        self.draw();
    }

    fn has(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    fn headline(&mut self) -> String {
        self.cx
            .read(|cx| self.tab.read(cx).words(cx).headline.to_string())
    }

    fn facts(&mut self) -> String {
        self.cx
            .read(|cx| self.tab.read(cx).words(cx).facts.to_string())
    }

    fn title(&mut self) -> String {
        self.cx.read(|cx| self.tab.read(cx).title(cx).to_string())
    }

    fn rows(&mut self) -> Vec<String> {
        self.cx.read(|cx| {
            let board = self.tab.read(cx).board(cx).expect("a board");
            board.rows.iter().map(|row| row.name.to_string()).collect()
        })
    }

    fn picked(&mut self) -> Option<String> {
        self.cx.read(|cx| {
            let tab = self.tab.read(cx);
            tab.picked().map(|item| item.location.to_string())
        })
    }

    fn place(&mut self) -> Option<String> {
        self.cx
            .read(|cx| self.tab.read(cx).location(cx).map(|at| at.to_string()))
    }

    fn navigate(&mut self, to: NavigateTo) {
        self.tab
            .clone()
            .update_in(&mut self.cx, |tab, window, cx| tab.navigate(to, window, cx));
        self.draw();
        self.wait("the board of the place", |tab, _| tab.making.is_none());
    }

    /// Goes to a place, or to the drives.
    fn go(&mut self, place: &str) {
        let place = (!place.is_empty()).then(|| at(place));
        self.tab
            .clone()
            .update_in(&mut self.cx, |tab, window, cx| tab.go(place, window, cx));
        self.draw();
    }

    /// As if the tab had been closed and opened again.
    fn forget(&mut self) {
        self.tab
            .clone()
            .update_in(&mut self.cx, |tab, _, _| tab.run = None);
    }

    fn run(&mut self, command: &str) {
        let action = self.cx.read(|cx| {
            let command = Command::find(command, cx).expect("a command");
            command.action().boxed_clone()
        });
        self.cx
            .update(|window, cx| Workbench::run(&*action, window, cx));
        self.draw();
    }
}

fn tab_of(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) -> Entity<StorageTab> {
    cx.read(|cx| {
        let tab = workbench.read(cx).active_tab().expect("a tab");
        tab.view().downcast().expect("a Storage tab")
    })
}

#[gpui::test]
fn a_drive_is_scanned_and_shown(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    assert_eq!(fixture.title(), "Storage (C:)");
    assert!(fixture.facts().starts_with("Scanned 7 files in "));
    assert_eq!(fixture.rows()[..2], ["build.vhdx", "test.vhdx"]);
    for id in ["storage.map", "storage.summary", "storage.largest.row:0"] {
        assert!(fixture.has(id), "{id}");
    }
    assert!(fixture.has("storage.category:archives"));
}

#[gpui::test]
fn the_keyboard_goes_everywhere(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    // Home is the largest item, and Enter on a file doesn't run it. No other kind of tab is here to show it.
    fixture.press("home");
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\VMs\build.vhdx"));
    fixture.press("right");
    assert_ne!(fixture.picked().as_deref(), Some(r"C:\VMs\build.vhdx"));
    fixture.press("left");
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\VMs\build.vhdx"));

    // Into a folder and out again: it is selected then.
    let users = at(r"C:\Users\sam\");
    fixture
        .tab
        .clone()
        .update_in(&mut fixture.cx, |tab, _, cx| {
            let board = tab.board(cx).expect("a board").clone();
            let node = board.tree.find(&users).expect("the folder");
            tab.select(Some(Target::Item(node)), cx);
        });
    fixture.press("enter");
    fixture.wait("the folder", |tab, _| tab.making.is_none());
    assert_eq!(fixture.place().as_deref(), Some(r"C:\Users\sam"));
    assert_eq!(fixture.headline(), "2.88 GB in sam");
    fixture.press("backspace");
    fixture.wait("the folder", |tab, _| tab.making.is_none());
    assert_eq!(fixture.place().as_deref(), Some(r"C:\Users"));
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\Users\sam"));
}

#[gpui::test]
fn the_history_works_and_scans_once(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let calls = fixture.disk.calls(Op::List);
    fixture.navigate(NavigateTo::Up);
    assert_eq!(fixture.place(), None);
    assert_eq!(fixture.title(), "Storage");
    assert!(fixture.has("storage.start"));
    fixture.navigate(NavigateTo::Back);
    assert_eq!(fixture.place().as_deref(), Some(r"C:\"));
    fixture.navigate(NavigateTo::Forward);
    fixture.navigate(NavigateTo::Back);
    assert!(fixture.has("storage.map"));
    assert_eq!(
        fixture.disk.calls(Op::List),
        calls,
        "nothing was read again"
    );
}

#[gpui::test]
fn the_folder_above_a_scan_is_scanned(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\Users\sam"));
    fixture.finish();
    assert_eq!(fixture.title(), "Storage (sam)");
    fixture.navigate(NavigateTo::Up);
    fixture.finish();
    assert_eq!(fixture.headline(), "2.88 GB in Users");
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\Users\sam"));
}

#[gpui::test]
fn a_scan_can_be_stopped_and_begun_again(cx: &mut TestAppContext) {
    let disk = disk();
    // The third folder takes for ever.
    let gate: Gate = disk.stall(Op::List, 3);
    let mut fixture = Fixture::on(disk, cx, Some(r"C:\"));
    gate.wait();
    assert_eq!(fixture.headline(), "Scanning Local Disk (C:)\u{2026}");
    assert!(fixture.facts().ends_with(" so far"));
    assert!(fixture.has("storage.progress"));
    fixture.run("storage.stop");
    fixture.wait("it stops", |tab, _| tab.is_in(&Phase::Stopped));
    assert!(fixture.facts().starts_with("Stopped after "));
    gate.release();
    fixture.press("f5");
    fixture.finish();
    assert!(fixture.facts().starts_with("Scanned 7 files"));
}

#[gpui::test]
fn deleting_asks_the_one_who_can(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let asked: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
    fixture.press("home delete");
    fixture.cx.update({
        let asked = asked.clone();
        |_, cx| {
            crate::set_delete_handler(
                move |items, permanently, _, _| {
                    let items = items.iter().map(|item| item.location.to_string());
                    asked
                        .borrow_mut()
                        .extend(items.map(|item| (item, permanently)));
                },
                cx,
            );
        }
    });
    assert!(asked.borrow().is_empty(), "nobody could delete yet");
    fixture.press("delete");
    fixture.press("shift-delete");
    let build = r"C:\VMs\build.vhdx".to_owned();
    assert_eq!(asked.take(), [(build.clone(), false), (build, true)]);

    // Windows needs its page file.
    let page_file = at(r"C:\pagefile.sys");
    fixture
        .tab
        .clone()
        .update_in(&mut fixture.cx, |tab, _, cx| {
            let board = tab.board(cx).expect("a board").clone();
            let node = board.tree.find(&page_file).expect("the file");
            tab.select(Some(Target::Item(node)), cx);
        });
    fixture.press("delete");
    assert!(asked.borrow().is_empty());

    // Once something is gone, its tile is.
    let gone = at(r"C:\VMs\build.vhdx");
    fixture.cx.update(|_, cx| crate::items_deleted(&[gone], cx));
    fixture.wait("the tile goes", |tab, cx| {
        let board = tab.board(cx).expect("a board");
        !board.rows.iter().any(|row| row.name == "build.vhdx")
    });
}

#[gpui::test]
fn a_category_and_a_filter_leave_less(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.click("storage.category:media");
    let only = |fixture: &mut Fixture| {
        fixture
            .cx
            .read(|cx| fixture.tab.read(cx).picture.read(cx).only())
    };
    assert_eq!(only(&mut fixture), Some(bex_scan::Category::Media));
    fixture.click("storage.category:media");
    assert_eq!(only(&mut fixture), None);

    fixture
        .tab
        .clone()
        .update_in(&mut fixture.cx, |tab, _, cx| {
            let filter = super::Filter {
                at_least: 1024 * MB,
                years: 3,
            };
            tab.set_filter(filter, tab.by, cx);
        });
    fixture.wait("the filter", |tab, _| tab.making.is_none());
    assert_eq!(fixture.rows(), ["test.vhdx"]);
}

#[gpui::test]
fn the_lists_hold_folders_and_files(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.click("storage.largest.folders");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    assert_eq!(fixture.rows(), ["VMs", "Users", "sam", "Videos", "Windows"]);
    fixture.click("storage.largest.files");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    assert_eq!(fixture.rows().len(), 7);
    assert_eq!(fixture.rows()[0], "build.vhdx");
    // A click selects, and the map knows.
    fixture.click("storage.largest.row:1");
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\VMs\test.vhdx"));
}

#[gpui::test]
fn the_pointer_finds_out_what_a_tile_is(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let map = fixture.cx.debug_bounds("storage.map").expect("the map");
    let inside = map.origin + gpui::point(px(40.), px(60.));
    fixture
        .cx
        .simulate_mouse_move(inside, None, Modifiers::default());
    fixture.draw();
    fixture
        .cx
        .executor()
        .advance_clock(Duration::from_millis(150));
    fixture.draw();
    assert!(fixture.has("storage.details"));
    let outside = map.origin - gpui::point(px(0.), px(20.));
    fixture
        .cx
        .simulate_mouse_move(outside, None, Modifiers::default());
    fixture.draw();
    assert!(!fixture.has("storage.details"));
}

#[gpui::test]
fn a_place_that_is_not_there_is_named(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\nowhere"));
    fixture.wait("it fails", |tab, _| {
        tab.run
            .as_ref()
            .is_some_and(|run| matches!(run.status.phase, Phase::Failed(_)))
    });
    fixture.draw();
    assert!(fixture.has("storage.message"));
    assert!(fixture.has("storage.tryagain"));
}

#[gpui::test]
fn a_narrow_window_has_only_the_map(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    assert!(fixture.has("storage.largest"));
    fixture.cx.simulate_resize(size(px(1000.), px(700.)));
    fixture.draw();
    fixture.draw();
    assert!(!fixture.has("storage.largest"));
    fixture.cx.simulate_resize(size(px(1440.), px(900.)));
    fixture.draw();
    fixture.draw();
    assert!(fixture.has("storage.largest"));
}

#[gpui::test]
fn a_tab_comes_back_where_it_was(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let sam: Location = at(r"C:\Users\sam");
    let opened = crate::request(sam.clone());
    let went = fixture
        .tab
        .clone()
        .update_in(&mut fixture.cx, |tab, window, cx| {
            tab.open_here(&opened, window, cx)
        });
    assert!(went);
    let state = fixture.cx.read(|cx| fixture.tab.read(cx).save_state(cx));
    let root = crate::saved_root(state.as_ref()).expect("it says what was scanned");
    assert!(root.is_same(&at(r"C:\")));
    fixture.cx.update(|window, cx| {
        crate::show(sam, OpenIn::NewTab, window, cx);
    });
    fixture.draw();
}

#[test]
fn the_address_bar_knows_the_word() {
    let place = |text: &str| crate::parse_address(text).map(|request| request.location);
    assert_eq!(place("storage"), Some(None));
    assert_eq!(place(" Storage "), Some(None));
    assert_eq!(place(r"Storage > C:\Users"), Some(Some(at(r"C:\Users"))));
    assert_eq!(place(r"C:\Storage"), None);
    assert_eq!(place("Storage room"), None);
    assert_eq!(place("Storage > Home"), None);
    assert_eq!(place("\u{E000}\u{E000}\u{E000}"), None);
}

#[gpui::test]
fn the_mouse_zooms_and_comes_to_rest(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let map = fixture.cx.debug_bounds("storage.map").expect("the map");
    // The label of the largest folder.
    let label = map.origin + gpui::point(px(20.), px(10.));
    let click = gpui::MouseDownEvent {
        position: label,
        click_count: 2,
        button: gpui::MouseButton::Left,
        ..Default::default()
    };
    fixture.cx.simulate_event(click);
    fixture.draw();
    fixture.wait("the folder", |tab, _| tab.making.is_none());
    fixture.draw();
    assert_eq!(fixture.place().as_deref(), Some(r"C:\VMs"));
    fixture.navigate(NavigateTo::Back);
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\VMs"));
    // Nothing asks for frames any more.
    fixture.cx.executor().advance_clock(Duration::from_secs(1));
    fixture.draw();
    assert!(!fixture.cx.platform_window().simulate_scheduled_frame());
}

#[gpui::test]
fn a_later_visit_begins_with_the_last_map(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("bex-storage-tab-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&folder);
    let kept = Cache::of_everything(folder.clone());
    let mut fixture = Fixture::new(cx, None);
    fixture
        .cx
        .update(|_, cx| cx.global_mut::<Shared>().cache = Some(kept.clone()));

    // Nothing is kept yet.
    fixture.go(r"C:\");
    fixture.wait("the first scan", |tab, _| tab.is_in(&Phase::Done));
    fixture.finish();
    let first = fixture.rows();
    fixture.wait("it is written", |_, _| kept.read(&at(r"C:\")).is_some());

    // This time the disk doesn't answer.
    let gate = fixture.disk.stall(Op::List, 1);
    fixture.go("");
    fixture.forget();
    fixture.go(r"C:\");
    fixture.wait("the last map", |tab, cx| tab.board(cx).is_some());
    assert_eq!(fixture.rows(), first);
    assert!(fixture.facts().ends_with("Updating\u{2026}"));
    assert!(fixture.has("storage.progress"));
    fixture.run("storage.stop");
    fixture.wait("it stops", |tab, _| tab.is_in(&Phase::Stopped));
    assert!(fixture.facts().ends_with("The update was stopped."));
    assert_eq!(fixture.rows(), first);
    gate.release();
    _ = std::fs::remove_dir_all(&folder);
}

#[gpui::test]
fn one_folder_can_be_read_again(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let add = |fixture: &Fixture, path: &str| {
        fixture.disk.add_file(&at(path), "");
        fixture
            .disk
            .edit(&at(path), |entry: &mut Entry| entry.size = 6000 * MB);
    };
    let knows = |tab: &StorageTab, path: &str| {
        let run = tab.run.as_ref();
        run.is_some_and(|run| run.scan.tree().find(&at(path)).is_some())
    };

    // By the person, in the folder that is shown.
    fixture.go(r"C:\VMs");
    add(&fixture, r"C:\VMs\new.vhdx");
    add(&fixture, r"C:\Users\sam\new.iso");
    fixture.run("storage.rescan_folder");
    fixture.wait("the new file", |tab, _| knows(tab, r"C:\VMs\new.vhdx"));
    fixture.finish();
    assert!(fixture.rows().iter().any(|name| name == "new.vhdx"));
    let tab = fixture.tab.clone();
    fixture
        .cx
        .read(|cx| assert!(!knows(tab.read(cx), r"C:\Users\sam\new.iso")));

    // By another part of Bex that changed something.
    fixture
        .cx
        .update(|_, cx| crate::folders_changed(&[at(r"C:\Users\sam")], cx));
    fixture.wait("the other one", |tab, _| {
        knows(tab, r"C:\Users\sam\new.iso")
    });
}
