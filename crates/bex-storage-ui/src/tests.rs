//! The tab as a whole, in a window, on a disk in memory.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{
    Entry, ErrorKind, Kind, Location, Scheme, Time,
    backend::Backends,
    testing::{Gate, MemBackend, Op, at},
};
use bex_platform::{Services, VolumeInfo};
use bex_scan::{
    Phase, SizeBy,
    map::{Rect, Tile, TileKind},
};
use bex_ui::{IconName, IconSource, Theme, ThemeChoice};
use bex_workbench::{
    AppSettings, Availability, Command, CommandScope, MenuEntry, NavigateTo, OpenIn, SelectedItem,
    TabEvent, TabItem, TabRequest, TabSelection, WindowRequest, Workbench, open_window,
    register_action, register_command,
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    Global, IntoElement, Modifiers, Render, SharedString, TestAppContext,
    TestBackgroundExecutorExt as _, VisualTestContext, Window, actions, div, px, size,
};

use super::{StorageTab, menu_entries};
use crate::{Shared, cache::Cache, picture::Target, place_to_show};

const MB: u64 = 1 << 20;

actions!(storage_tests, [Delete, DeletePermanently]);

/// What was to be deleted, and whether for good. And what the question about the last one has to say.
#[derive(Default)]
struct Asked(Vec<(String, bool)>, Option<String>);

impl Global for Asked {}

/// The commands of the Files tab, as the crate that has them registers them.
fn register_files_commands(cx: &mut App) {
    cx.set_global(Asked::default());
    let has_items = |scope: &CommandScope, cx: &App| scope.selection(cx).count > 0;
    let commands = [
        Command::new("files.delete", "Delete", Delete).enabled(has_items),
        Command::new(
            "files.delete_permanently",
            "Delete permanently",
            DeletePermanently,
        )
        .enabled(has_items),
    ];
    for command in commands {
        register_command(command, cx);
    }
    fn ask(workbench: &Entity<Workbench>, for_good: bool, window: &Window, cx: &mut App) {
        let scope = workbench.read(cx).command_scope(window, cx);
        let selection = scope.selection(cx);
        let items = selection.items();
        let items = items.iter().map(|it| (it.location.to_string(), for_good));
        let asked = cx.global_mut::<Asked>();
        asked.0.extend(items);
        asked.1 = selection.warning.map(|warning| warning.to_string());
    }
    register_action(
        |_: &Delete, workbench, window, cx| ask(workbench, false, window, cx),
        cx,
    );
    register_action(
        |_: &DeletePermanently, workbench, window, cx| ask(workbench, true, window, cx),
        cx,
    );
}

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

/// Another folder, `C:\Work\2025\notes`, that has no tile of its own on the map of the drive: `2025` has one.
fn disk_with_notes() -> MemBackend {
    let disk = disk();
    for i in 0..40 {
        let file = at(&format!(r"C:\Work\2025\notes\{i}.txt"));
        disk.add_file(&file, "");
        disk.edit(&file, |entry| entry.size = 5 * MB);
        disk.add_file(&at(&format!(r"C:\Work\2026\{i}.txt")), "");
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
            register_files_commands(cx);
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
                // While something moves, drawing ends after some frames and not with the last news.
                return self.draw();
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

    /// Long enough for a new size of the window to settle.
    fn rest(&mut self) {
        self.cx
            .executor()
            .advance_clock(Duration::from_millis(1000));
        self.draw();
    }

    fn select(&mut self, item: &str) {
        let item = at(item);
        self.tab.clone().update(&mut self.cx, |tab, cx| {
            let board = tab.board(cx).expect("a board").clone();
            let node = board.tree.find(&item).expect("the item");
            tab.select(Some(Target::Item(node)), cx);
        });
        self.draw();
    }

    fn choose(&mut self, by: SizeBy) {
        self.tab
            .clone()
            .update(&mut self.cx, |tab, cx| tab.set_filter(tab.filter, by, cx));
        self.wait("the board", |tab, _| tab.making.is_none());
    }

    fn filter(&mut self, at_least: u64, years: i64) {
        let filter = super::Filter { at_least, years };
        self.tab
            .clone()
            .update(&mut self.cx, |tab, cx| tab.set_filter(filter, tab.by, cx));
        self.wait("the filter", |tab, _| tab.making.is_none());
    }

    /// The texts at the left of the status bar.
    fn status(&mut self) -> Vec<String> {
        self.cx.read(|cx| {
            let texts = self.tab.read(cx).status(cx).into_iter();
            texts.map(|text| text.text.to_string()).collect()
        })
    }

    fn asked(&mut self) -> Vec<(String, bool)> {
        self.cx
            .update(|_, cx| std::mem::take(&mut cx.global_mut::<Asked>().0))
    }

    /// What whoever deletes was told to say in the question.
    fn warning(&mut self) -> Option<String> {
        self.cx
            .update(|_, cx| std::mem::take(&mut cx.global_mut::<Asked>().1))
    }

    fn availability(&mut self, command: &str) -> Availability {
        self.cx.update(|window, cx| {
            let workbench = Workbench::of(window, cx).expect("a workbench");
            let scope = workbench.read(cx).command_scope(window, cx);
            let command = Command::find(command, cx).expect("a command");
            command.availability(&scope, cx)
        })
    }

    /// The part of the list beside the map that has the keyboard.
    fn focused_part(&mut self) -> Option<&'static str> {
        let tab = self.tab.clone();
        self.cx
            .update(|window, cx| tab.read(cx).side.read(cx).focused_part(window))
    }

    /// What is drawn, and whether it is only stretched.
    fn tiles(&mut self) -> (Vec<Tile>, bool) {
        self.cx.read(|cx| self.tab.read(cx).map.read(cx).tiles())
    }

    /// What shares are parts of.
    fn whole(&mut self) -> String {
        self.cx.read(|cx| {
            let board = self.tab.read(cx).board(cx).expect("a board");
            board.whole_name.to_string()
        })
    }

    fn filter_button(&mut self) -> String {
        self.cx.read(|cx| self.tab.read(cx).filter_name())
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
fn the_commands_of_the_files_tab_work_here(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.press("delete");
    assert!(fixture.asked().is_empty(), "nothing is selected");
    fixture.press("home delete");
    fixture.press("shift-delete");
    let build = r"C:\VMs\build.vhdx".to_owned();
    assert_eq!(fixture.asked(), [(build.clone(), false), (build, true)]);

    // Windows needs its page file. The other commands don't mind.
    fixture.select(r"C:\pagefile.sys");
    fixture.press("delete");
    fixture.press("shift-delete");
    assert!(fixture.asked().is_empty());
    assert_eq!(
        fixture.availability("files.delete").reason().as_deref(),
        Some("Windows uses this file. Change its size in Windows Settings.")
    );
    assert!(fixture.availability("storage.open_location").is_enabled());
    fixture.select(r"C:\Windows");
    assert!(fixture.availability("files.delete").is_enabled());
}

/// Two with one id end a debug build, and in a release build a screen reader gets only the first of them.
#[gpui::test]
fn no_two_lines_of_a_menu_have_one_id(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.select(r"C:\Windows");
    let tab = fixture.tab.downgrade();
    let menus = fixture.cx.update(|window, cx| {
        let workbench = Workbench::of(window, cx).expect("a workbench");
        let scope = workbench.read(cx).command_scope(window, cx);
        let bar = scope.tab.as_ref().expect("a tab").command_bar(cx);
        [
            bar.more.expect("a menu")(&scope, cx),
            menu_entries(&tab, window, cx).expect("a folder's menu"),
        ]
    });
    let ids = menus.map(|menu| {
        let items = menu.iter().filter_map(|entry| match entry {
            MenuEntry::Item(item) => Some(item.id().trim_start_matches("menu.").to_owned()),
            _ => None,
        });
        items.collect::<Vec<_>>()
    });
    assert!(ids[0].ends_with(&["tabsside".into(), "open".into()]));
    assert!(ids[1].starts_with(&["open".into(), "openinnewtab".into()]));
    for ids in ids {
        let different: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(different.len(), ids.len(), "{ids:?}");
    }
}

#[gpui::test]
fn a_tile_goes_with_its_file_and_comes_back(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.press("home");
    let has_it = |tab: &StorageTab, cx: &gpui::App| {
        let board = tab.board(cx).expect("a board");
        board.rows.iter().any(|row| row.name == "build.vhdx")
    };
    let gone = [at(r"C:\VMs\build.vhdx"), at(r"D:\elsewhere.txt")];
    fixture
        .cx
        .update(|_, cx| crate::items_deleted(&gone[..], cx));
    fixture.wait("the tile goes", |tab, cx| !has_it(tab, cx));
    assert_eq!(fixture.picked(), None);
    assert!(!fixture.cx.read(|cx| fixture.tab.read(cx).is_scanning()));
    // Undone. It was on the disk all the time.
    fixture
        .cx
        .update(|_, cx| crate::folders_changed(&[at(r"C:\VMs")], cx));
    fixture.wait("the tile comes back", has_it);
}

/// Whoever deletes a folder full of files from a list in Bex must not hold up the window with a Storage tab in it.
#[gpui::test]
fn thousands_of_deleted_items_cost_the_main_thread_nothing(cx: &mut TestAppContext) {
    let disk = disk();
    let name = |i: usize| at(&format!(r"C:\many\file {i}.txt"));
    for i in 0..10_000 {
        disk.add_file(&name(i), "text");
    }
    let mut fixture = Fixture::on(disk, cx, Some(r"C:\"));
    fixture.finish();
    let items: Vec<_> = (1..10_000).map(name).collect();
    let started = Instant::now();
    fixture.cx.update(|_, cx| crate::items_deleted(items, cx));
    let took = started.elapsed();
    // Looking for them one after the other took 400 ms for 2,000 of 20,000.
    assert!(took < Duration::from_millis(50), "{took:?}");
    fixture.wait("they are gone", |tab, _| {
        let run = tab.run.as_ref().expect("a scan");
        run.scan.tree().total().files == 8
    });
}

#[gpui::test]
fn by_file_size_every_number_is_about_the_files(cx: &mut TestAppContext) {
    let disk = disk();
    // A disk of a virtual machine that is mostly empty.
    disk.edit(&at(r"C:\VMs\test.vhdx"), |entry: &mut Entry| {
        entry.allocated = Some(0);
    });
    let mut fixture = Fixture::on(disk, cx, Some(r"C:\"));
    fixture.finish();
    let volume = VolumeInfo {
        label: String::new(),
        file_system: "NTFS".into(),
        total: 10_000 * MB,
        free: 1_000 * MB,
        read_only: false,
    };
    fixture.tab.clone().update(&mut fixture.cx, |tab, cx| {
        tab.drives.update(cx, |drives, cx| {
            drives.set_volume(&at(r"C:\"), volume, cx);
        });
    });
    fixture.choose(SizeBy::OnDisk);
    assert_eq!(fixture.headline(), "8.78 GB used, 0.97 GB free");
    assert!(
        fixture
            .cx
            .read(|cx| fixture.tab.read(cx).words(cx).volume.is_some())
    );
    assert_eq!(fixture.whole(), "used space");
    assert_eq!(fixture.filter_button(), "All files");

    fixture.choose(SizeBy::Content);
    assert_eq!(fixture.headline(), "9.91 GB of files on Local Disk (C:)");
    // So the bar has no part for what is free, and nothing is "not on the map".
    assert!(
        fixture
            .cx
            .read(|cx| fixture.tab.read(cx).words(cx).volume.is_none())
    );
    assert_eq!(fixture.whole(), "all files here");
    assert_eq!(fixture.filter_button(), "All files, by file size");
    let other_size = |fixture: &mut Fixture, name: &str| {
        fixture.cx.read(|cx| {
            let board = fixture.tab.read(cx).board(cx).expect("a board");
            let row = board.rows.iter().find(|row| row.name == name);
            row.expect("a row").other_size.clone().map(String::from)
        })
    };
    assert_eq!(
        other_size(&mut fixture, "test.vhdx").as_deref(),
        Some("On disk 0 bytes")
    );
    assert_eq!(other_size(&mut fixture, "build.vhdx"), None);
    fixture.go(r"C:\Users\sam");
    fixture.wait("the folder", |tab, _| tab.making.is_none());
    assert_eq!(fixture.headline(), "2.88 GB of files in sam");
}

#[gpui::test]
fn a_bucket_is_shown_and_changes_no_choice(cx: &mut TestAppContext) {
    let disk = disk();
    for (key, size) in [
        ("logs/2026/a.log", 300),
        ("logs/b.log", 40),
        ("index.html", 1),
    ] {
        let object = at(&format!("s3://site/{key}"));
        disk.add_file(&object, "");
        disk.edit(&object, |entry: &mut Entry| entry.size = size * MB);
    }
    let mut fixture = Fixture::on(disk, cx, Some("s3://site/"));
    fixture.finish();
    assert_eq!(fixture.title(), "Storage (site)");
    assert_eq!(fixture.headline(), "341 MB in site");
    assert_eq!(fixture.rows()[0], "a.log");
    assert_eq!(fixture.filter_button(), "All files");
    fixture.go("s3://site/logs/");
    fixture.wait("the folder", |tab, _| tab.making.is_none());
    assert_eq!(fixture.headline(), "340 MB in logs");
    fixture.navigate(NavigateTo::Up);
    assert_eq!(fixture.picked().as_deref(), Some("s3://site/logs/"));
    fixture
        .cx
        .update(|_, cx| crate::items_deleted([at("s3://site/logs/b.log")], cx));
    fixture.wait("the object goes", |tab, cx| {
        tab.board(cx).is_some_and(|board| board.total == 301 * MB)
    });

    // S3 has one size. The drive after it is still measured the way it was.
    let by = |fixture: &mut Fixture| {
        let tab = fixture.tab.clone();
        fixture
            .cx
            .read(|cx| tab.read(cx).board(cx).map(|board| board.show.by))
    };
    assert_eq!(by(&mut fixture), Some(SizeBy::Content));
    fixture.go(r"C:\");
    fixture.wait("the drive", |tab, _| {
        tab.is_in(&Phase::Scanning) || tab.is_in(&Phase::Done)
    });
    fixture.finish();
    assert_eq!(by(&mut fixture), Some(SizeBy::OnDisk));
    assert_eq!(fixture.filter_button(), "All files");
}

/// The Tab key leads through every control beside the map.
#[gpui::test]
fn the_tab_key_reaches_every_control(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.press("home");
    let mut parts = Vec::new();
    for _ in 0..3 {
        fixture.press("tab");
        parts.push(fixture.focused_part());
    }
    assert_eq!(parts, [Some("lists"), Some("sort"), Some("rows")]);
    fixture.press("shift-tab enter");
    assert!(fixture.has("menu.name"));
    fixture.press("escape");
    assert_eq!(fixture.focused_part(), Some("sort"));
    fixture.press("tab");
    assert_eq!(fixture.focused_part(), Some("rows"));
    fixture.press("down");
    assert!(fixture.picked().is_some());
}

#[gpui::test]
fn a_folder_that_is_gone_can_be_looked_for_again(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    let new = at(r"C:\Users\sam\New\film.mp4");
    fixture.go(r"C:\Users\sam\New");
    fixture.wait("the message", |tab, _| tab.is_gone);
    assert!(fixture.has("storage.message"));
    // Still not there.
    let calls = fixture.disk.calls(Op::List);
    fixture.click("storage.tryagain");
    let disk = fixture.disk.clone();
    fixture.wait("it is looked for", |tab, _| {
        disk.calls(Op::List) > calls && tab.is_in(&Phase::Done)
    });
    assert!(fixture.has("storage.tryagain"));

    fixture.disk.add_file(&new, "");
    fixture
        .disk
        .edit(&new, |entry: &mut Entry| entry.size = 700 * MB);
    let button = fixture
        .cx
        .read(|cx| fixture.tab.read(cx).message_focus.clone());
    fixture.cx.update(|window, cx| window.focus(&button, cx));
    fixture.press("enter");
    fixture.wait("the folder", |tab, cx| tab.board(cx).is_some());
    assert_eq!(fixture.rows(), ["film.mp4"]);
    assert!(!fixture.has("storage.message"));
    // The button had the keyboard, and now the map has it.
    fixture.press("home");
    assert_eq!(fixture.picked(), Some(new.to_string()));
}

/// The scan keeps what it knows of a place that doesn't answer. Of one that is gone, a map would be a lie.
#[gpui::test]
fn a_rescan_says_when_the_place_is_gone(cx: &mut TestAppContext) {
    let place = r"C:\VMs";
    let mut fixture = Fixture::new(cx, Some(place));
    fixture.finish();
    let headline = fixture.headline();
    fixture.press("home");
    assert!(fixture.picked().is_some());

    // The server or the drive doesn't answer: the map stays, with the reason above it.
    fixture.disk.refuse(&at(place), Some(ErrorKind::Offline));
    fixture.run("storage.rescan");
    let failed = |tab: &StorageTab, _: &App| {
        let phase = tab.run.as_ref().map(|run| &run.status.phase);
        matches!(phase, Some(Phase::Failed(_))) && tab.making.is_none()
    };
    fixture.wait("it fails", failed);
    assert_eq!(fixture.headline(), headline);
    assert_eq!(
        fixture.facts(),
        "Can't reach VMs. Check the network or VPN."
    );
    assert!(!fixture.has("storage.message"));

    // Somebody has renamed it.
    fixture.disk.refuse(&at(place), Some(ErrorKind::NotFound));
    fixture.run("storage.rescan");
    fixture.wait("it is gone", |tab, cx| {
        failed(tab, cx) && tab.board(cx).is_none()
    });
    assert!(fixture.has("storage.message"));
    assert_eq!(fixture.picked(), None);
    assert_eq!(fixture.facts(), "");
    let run = |tab: &StorageTab| tab.run.as_ref().is_some_and(|run| run.is_gone);
    let calls = fixture.disk.calls(Op::List);
    let disk = fixture.disk.clone();
    fixture.click("storage.tryagain");
    fixture.wait("it is looked for", |tab, cx| {
        assert!(
            tab.board(cx).is_none(),
            "the old map is not shown meanwhile"
        );
        disk.calls(Op::List) > calls && failed(tab, cx)
    });
    assert!(fixture.has("storage.tryagain"));

    // And back.
    fixture.disk.refuse(&at(place), None);
    fixture.click("storage.tryagain");
    fixture.wait("the folder", |tab, cx| !run(tab) && tab.board(cx).is_some());
    fixture.finish();
    assert_eq!(fixture.headline(), headline);
    assert!(!fixture.has("storage.message"));
}

#[gpui::test]
fn a_folder_that_could_not_be_read_can_be_tried_again(cx: &mut TestAppContext) {
    let disk = disk();
    let private = at(r"C:\Users\sam\Videos");
    disk.refuse(&private, Some(ErrorKind::AccessDenied));
    let mut fixture = Fixture::on(disk, cx, Some(r"C:\"));
    fixture.finish();
    fixture.go(r"C:\Users\sam\Videos");
    fixture.wait("the folder", |tab, _| tab.making.is_none());
    assert!(fixture.has("storage.message"));
    fixture.disk.refuse(&private, None);
    fixture.click("storage.tryagain");
    fixture.wait("its files", |tab, cx| {
        tab.board(cx).is_some_and(|board| board.total > 0)
    });
    assert_eq!(fixture.rows(), ["walk.mp4", "talk.mp4"]);
    assert!(!fixture.has("storage.message"));
}

/// "Scan storage" for a file, when the tab shows its folder already.
#[gpui::test]
fn an_item_is_selected_where_the_tab_is(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\Users\sam"));
    fixture.finish();
    let mut request = crate::request(at(r"C:\Users\sam"));
    request.select = at(r"C:\report.docx").file_name();
    let went = fixture
        .tab
        .clone()
        .update_in(&mut fixture.cx, |tab, window, cx| {
            tab.open_here(&request, window, cx)
        });
    assert!(went);
    let report = r"C:\Users\sam\report.docx";
    assert_eq!(fixture.picked().as_deref(), Some(report));
}

/// They have no room on the map of the folder they are in, so a list shows them.
#[gpui::test]
fn the_small_items_of_the_folder_that_is_shown_open_as_a_list(cx: &mut TestAppContext) {
    let disk = disk();
    for i in 0..3000 {
        let note = at(&format!(r"C:\note {i}.txt"));
        disk.add_file(&note, "");
        disk.edit(&note, |entry: &mut Entry| entry.size = MB / 2);
    }
    let mut fixture = Fixture::on(disk, cx, Some(r"C:\"));
    fixture.finish();
    let (tiles, _) = fixture.tiles();
    let small = tiles.iter().find(|tile| {
        matches!(tile.kind, TileKind::Rest { .. }) && tile.node == bex_scan::NodeId::ROOT
    });
    let small = Target::Rest(small.expect("a tile for the small files").node);
    let opened = fixture.cx.update(|window, cx| {
        fixture
            .tab
            .update(cx, |tab, cx| tab.open(small, window, cx));
        Workbench::of(window, cx).expect("a workbench")
    });
    fixture.draw();
    // No Files tab is here, and a Storage tab can show the place too.
    let places = fixture.cx.read(|cx| {
        let tabs = opened.read(cx).tabs();
        tabs.filter_map(|tab| tab.location(cx)).collect::<Vec<_>>()
    });
    assert_eq!(places, [at(r"C:\"), at(r"C:\")]);
}

#[gpui::test]
fn tiles_stay_where_they_are_while_the_window_is_resized(cx: &mut TestAppContext) {
    let disk = disk();
    for i in 0..60_u64 {
        let file = at(&format!(r"C:\Games\level {i}.pak"));
        disk.add_file(&file, "");
        disk.edit(&file, |entry: &mut Entry| entry.size = (20 + i * i) * MB);
    }
    let mut fixture = Fixture::on(disk, cx, Some(r"C:\"));
    fixture.finish();
    fixture.rest();
    let resize = |fixture: &mut Fixture, width: f32| {
        fixture.cx.simulate_resize(size(px(width), px(900.)));
        fixture.cx.run_until_parked();
        fixture.cx.platform_window().simulate_scheduled_frame();
        fixture.cx.run_until_parked();
    };
    const STEP: f32 = 4.;
    let (mut before, _) = fixture.tiles();
    let mut width = 1440.;
    for _ in 0..40 {
        width -= STEP;
        resize(&mut fixture, width);
        let (tiles, is_stretched) = fixture.tiles();
        assert!(is_stretched);
        assert_eq!(tiles.len(), before.len());
        for (new, old) in tiles.iter().zip(&before) {
            assert_eq!((new.node, new.kind), (old.node, old.kind));
            let edges = |tile: &Tile| {
                let Rect { x, y, w, h } = tile.rect;
                [x, y, x + w, y + h]
            };
            for (new, old) in edges(new).into_iter().zip(edges(old)) {
                assert!((new - old).abs() <= STEP + 2., "{old} became {new}");
            }
        }
        before = tiles;
    }
    // Once the person holds still they are laid out for the new size, and then nothing happens any more.
    fixture.rest();
    let (settled, is_stretched) = fixture.tiles();
    assert!(!is_stretched);
    assert!(!fixture.cx.platform_window().simulate_scheduled_frame());
    // A window that is maximized and restored has nothing in between.
    resize(&mut fixture, width + 300.);
    assert!(!fixture.tiles().1);
    fixture.rest();
    resize(&mut fixture, width);
    assert_eq!(fixture.tiles(), (settled, false));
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

/// What isn't on the screen must never be deleted.
#[gpui::test]
fn what_the_filter_hides_is_not_selected_any_more(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    // A file that is too small, one that is too new, and a folder of which nothing is left.
    for (item, at_least, years) in [
        (r"C:\Users\sam\report.docx", 100 * MB, 0),
        (r"C:\VMs\build.vhdx", 0, 3),
        (r"C:\Windows", 1024 * MB, 0),
    ] {
        fixture.filter(0, 0);
        fixture.select(item);
        assert_eq!(fixture.picked().as_deref(), Some(item));
        assert_eq!(fixture.status().len(), 2);
        fixture.filter(at_least, years);
        assert_eq!(fixture.picked(), None, "{item}");
        assert_eq!(fixture.status().len(), 1, "nothing is selected");
        assert!(!fixture.availability("files.delete").is_enabled());
        fixture.press("delete");
        fixture.press("shift-delete");
        assert!(!fixture.has("dialog.delete"));
        // It isn't selected behind the person's back when it is there again.
        fixture.filter(0, 0);
        assert_eq!(fixture.picked(), None, "{item}");
        assert!(fixture.asked().is_empty(), "{item}");
    }
    // What is still there stays selected.
    let build = r"C:\VMs\build.vhdx";
    fixture.select(build);
    fixture.filter(1024 * MB, 0);
    assert_eq!(fixture.picked().as_deref(), Some(build));
    fixture.press("delete");
    assert_eq!(fixture.asked(), [(build.to_owned(), false)]);
}

/// The list beside the map can hold items without a tile of their own. Another list has other rows.
#[gpui::test]
fn what_leaves_the_list_is_not_selected_any_more(cx: &mut TestAppContext) {
    let mut fixture = Fixture::on(disk_with_notes(), cx, Some(r"C:\"));
    fixture.finish();
    fixture.click("storage.largest.folders");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    let notes = r"C:\Work\2025\notes".to_owned();
    assert_eq!(fixture.rows()[7], "notes");
    fixture.click("storage.largest.row:7");
    assert_eq!(fixture.picked().as_ref(), Some(&notes));
    fixture.press("delete");
    assert_eq!(fixture.asked(), [(notes, false)]);
    // The ring is around all of `2025` then.
    fixture.click("storage.largest.items");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    assert_eq!(fixture.picked(), None);
    fixture.press("delete");
    assert!(fixture.asked().is_empty());

    // A folder with its name in a label is on the map, whatever the list has.
    fixture.click("storage.largest.folders");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    fixture.click("storage.largest.row:1");
    fixture.click("storage.largest.items");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\Users"));

    // The filter is for the list too.
    fixture.click("storage.largest.folders");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    fixture.click("storage.largest.row:4");
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\Windows"));
    fixture.filter(1024 * MB, 0);
    assert_eq!(fixture.rows(), ["VMs", "Users", "sam", "Videos"]);
    assert_eq!(fixture.picked(), None);
}

#[gpui::test]
fn a_folder_goes_with_what_the_filter_hides_only_after_a_question(cx: &mut TestAppContext) {
    let mut fixture = Fixture::new(cx, Some(r"C:\"));
    fixture.finish();
    fixture.filter(1024 * MB, 0);
    // Everything in this one is on the map.
    let machines = r"C:\VMs".to_owned();
    fixture.select(&machines);
    fixture.press("delete");
    assert_eq!(fixture.asked(), [(machines, false)]);
    assert_eq!(fixture.warning(), None);
    // This one has a report too.
    let sam = r"C:\Users\sam".to_owned();
    fixture.select(&sam);
    fixture.press("delete");
    assert!(fixture.has("dialog.delete"));
    assert!(fixture.asked().is_empty());
    // Enter alone is "Cancel".
    fixture.press("enter");
    assert!(!fixture.has("dialog.delete"));
    assert!(fixture.asked().is_empty());
    fixture.press("delete");
    fixture.click("dialog.primary");
    assert_eq!(fixture.asked(), [(sam.clone(), false)]);
    assert_eq!(fixture.warning(), None, "it is said already");
    // The answer was for once.
    fixture.press("delete");
    assert!(fixture.has("dialog.delete"));
    fixture.press("escape");
    assert!(fixture.asked().is_empty());

    // For good there is a question anyway. It says this too, so there is no other one before it.
    let hides = "The filter hides 1 of the 3 files in this folder, 50.0 MB. All 3 will be deleted.";
    for _ in 0..2 {
        fixture.press("shift-delete");
        assert!(!fixture.has("dialog.delete"));
        assert_eq!(fixture.asked(), [(sam.clone(), true)]);
        assert_eq!(fixture.warning().as_deref(), Some(hides));
    }
    // And if the settings say so for the Recycle Bin.
    let confirm = |yes: bool, fixture: &mut Fixture| {
        fixture.cx.update(|_, cx| {
            AppSettings::update(cx, |settings| settings.confirm_recycle = yes);
        });
    };
    confirm(true, &mut fixture);
    fixture.press("delete");
    assert!(!fixture.has("dialog.delete"));
    assert_eq!(fixture.asked(), [(sam.clone(), false)]);
    assert_eq!(fixture.warning().as_deref(), Some(hides));
    confirm(false, &mut fixture);

    // Without the filter it is all there to see.
    fixture.filter(0, 0);
    assert_eq!(fixture.picked().as_ref(), Some(&sam));
    fixture.press("delete");
    assert_eq!(fixture.asked(), [(sam.clone(), false)]);
    fixture.press("shift-delete");
    assert_eq!(fixture.asked(), [(sam, true)]);
    assert_eq!(fixture.warning(), None);
}

/// A narrow window has no room for the list, and with it goes the row of what is selected.
#[gpui::test]
fn an_item_without_a_tile_or_a_row_goes_only_after_a_question(cx: &mut TestAppContext) {
    let mut fixture = Fixture::on(disk_with_notes(), cx, Some(r"C:\"));
    fixture.finish();
    fixture.click("storage.largest.folders");
    fixture.wait("the list", |tab, _| tab.making.is_none());
    fixture.click("storage.largest.row:7");
    fixture.cx.simulate_resize(size(px(1000.), px(700.)));
    fixture.draw();
    fixture.rest();
    assert!(!fixture.has("storage.largest"));
    let notes = r"C:\Work\2025\notes".to_owned();
    // Quick Look can still show it, so it stays selected.
    assert_eq!(fixture.picked().as_ref(), Some(&notes));
    fixture.press("delete");
    assert!(fixture.has("dialog.delete"));
    assert!(fixture.asked().is_empty());
    fixture.click("dialog.primary");
    assert_eq!(fixture.asked(), [(notes.clone(), false)]);
    // The other command has a question of its own, with the name in it.
    fixture.press("shift-delete");
    assert!(!fixture.has("dialog.delete"));
    assert_eq!(fixture.asked(), [(notes, true)]);
    // What has a tile is on the screen.
    fixture.press("home delete");
    assert_eq!(fixture.asked(), [(r"C:\VMs\build.vhdx".to_owned(), false)]);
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

/// On a real map: between tiles of one folder and of two, at every depth and at the edges.
#[gpui::test]
fn a_folder_is_pointed_at_only_by_its_name(cx: &mut TestAppContext) {
    let mut fixture = Fixture::on(disk_with_notes(), cx, Some(r"C:\"));
    fixture.finish();
    let map = fixture.cx.debug_bounds("storage.map").expect("the map");
    let (tiles, _) = fixture.tiles();
    assert!(tiles.iter().any(|tile| tile.kind == TileKind::Group));
    let label = bex_scan::map::MapStyle::default().label;
    let mut at = (0., 0.);
    while at.1 < f32::from(map.size.height) {
        let tile = bex_scan::map::tile_at(&tiles, at.0, at.1).map(|tile| tiles[tile]);
        let tile = tile.unwrap_or_else(|| panic!("nothing at {at:?}"));
        assert!(
            tile.kind != TileKind::Group || at.1 < tile.rect.y + label + 0.5,
            "a folder at {at:?}"
        );
        at.0 += 0.5;
        if at.0 >= f32::from(map.size.width) {
            at = (0., at.1 + 0.5);
        }
    }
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
fn coming_out_of_a_deep_folder_selects_what_has_the_ring(cx: &mut TestAppContext) {
    let mut fixture = Fixture::on(disk_with_notes(), cx, Some(r"C:\Work\2025\notes"));
    fixture.finish();
    fixture.go(r"C:\");
    fixture.finish();
    // The folder has no tile of its own on the map of the drive. "Delete" must not take less than what the ring is around.
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\Work\2025"));
    let picked = fixture.cx.read(|cx| {
        let board = fixture.tab.read(cx).board(cx).expect("a board");
        board.tree.find(&at(r"C:\Work\2025"))
    });
    let (tiles, _) = fixture.tiles();
    assert!(tiles.iter().any(|tile| Some(tile.node) == picked));
    // One with a tile is selected itself, however deep it is.
    fixture.go(r"C:\Users\sam\Videos");
    fixture.finish();
    fixture.go(r"C:\");
    fixture.finish();
    assert_eq!(fixture.picked().as_deref(), Some(r"C:\Users\sam\Videos"));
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

/// A tab of another kind: a list, somewhere, with one item selected.
struct List {
    at: Location,
    item: SelectedItem,
    focus: FocusHandle,
}

impl EventEmitter<TabEvent> for List {}

impl Focusable for List {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for List {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl TabItem for List {
    fn kind(&self) -> &'static str {
        "list"
    }

    fn title(&self, _: &App) -> SharedString {
        self.at.title().into()
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Folder.into()
    }

    fn location(&self, _: &App) -> Option<Location> {
        Some(self.at.clone())
    }

    fn selection(&self, _: &App) -> TabSelection {
        let item = self.item.clone();
        TabSelection::new(Some(item.clone()), true, 1, move || vec![item.clone()])
    }
}

/// "Scan storage" is for everything that has items in it, wherever it is listed.
#[gpui::test]
fn drives_and_shares_can_be_shown_like_folders(cx: &mut TestAppContext) {
    let shown = |list: Location, item: &str, kind: Kind| {
        cx.update(|cx| {
            let item = SelectedItem {
                location: at(item),
                entry: Entry::new("item", kind),
            };
            let tab = cx.new(|cx| List {
                at: list,
                item,
                focus: cx.focus_handle(),
            });
            let scope = CommandScope {
                tab: Some(Box::new(tab)),
                preview_shown: false,
            };
            place_to_show(&scope, cx).map(|place| place.to_string())
        })
    };
    let some = |place: &str| Some(place.to_owned());
    let (drive, mapped, share) = (r"C:\", r"X:\", r"\\server\projects");
    assert_eq!(shown(Location::Home, drive, Kind::Drive), some(drive));
    assert_eq!(shown(Location::ThisPc, mapped, Kind::Drive), some(mapped));
    assert_eq!(shown(at(r"\\server"), share, Kind::Share), some(share));
    let (folder, file) = (r"C:\VMs", r"C:\VMs\a.txt");
    assert_eq!(shown(at(drive), folder, Kind::Folder), some(folder));
    // For a file it is the folder that the tab shows, if it shows one.
    assert_eq!(shown(at(folder), file, Kind::File), some(folder));
    assert_eq!(shown(Location::Home, file, Kind::File), None);
}
