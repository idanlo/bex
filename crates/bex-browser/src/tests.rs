//! The list in a simulated window, on a disk in memory.

use std::{sync::Arc, time::Duration};

use bex_archive::Archives;
use bex_core::{
    Entry, Name,
    backend::{Backend as _, Backends},
    dir::{DirEngine, LoadState},
    entry::{Attrs, Kind},
    error::ErrorKind,
    location::Scheme,
    sort::NaturalKeyer,
    testing::{MemBackend, Op, at},
};
use bex_platform::Services;
use bex_settings::DataFolder;
use bex_ui::{Theme, ThemeChoice};
use bex_workbench::{
    AppSettings, AppState, MenuEntry, NavigateTo, TabItem as _, TabRequest, WindowRequest,
    Workbench, open_window,
};
use gpui::{
    AnyWindowHandle, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    TestAppContext, TestBackgroundExecutorExt as _, VisualTestContext, point, px, size,
};
use serde_json::json;

use crate::{Ahead, BrowserServices, FilesTab, listing::Listing};

mod archives;
mod grid;
mod groups;
mod kept;
mod objects;
mod pin_order;
mod pins;
mod places;
mod recents;
mod recycle_bin;
mod renames;
mod search;
mod types;

struct Fixture {
    cx: VisualTestContext,
    workbench: Entity<Workbench>,
    tab: Entity<FilesTab>,
    disk: MemBackend,
    _data: tempfile::TempDir,
}

impl Fixture {
    /// A window at a folder of a disk that `fill` puts things on.
    fn new(cx: &mut TestAppContext, folder: &str, fill: impl FnOnce(&MemBackend)) -> Self {
        let disk = MemBackend::new();
        fill(&disk);
        Self::on(cx, folder, disk, Services::fallback(), false)
    }

    /// The same with other services than the fallback. `ahead`: the folder is read before there is a window.
    fn on(
        cx: &mut TestAppContext,
        folder: &str,
        disk: MemBackend,
        platform: Services,
        ahead: bool,
    ) -> Self {
        // Listings come from real threads.
        cx.executor().allow_parking();
        let data = tempfile::tempdir().expect("a folder for settings");
        let store = DataFolder::at(data.path());
        let backends = Backends::new();
        let shared: Arc<dyn bex_core::backend::Backend> = Arc::new(disk.clone());
        backends.register(Scheme::Local, move |_, _| Ok(shared.clone()));
        let bucket: Arc<dyn bex_core::backend::Backend> = Arc::new(objects::Bucket(disk.clone()));
        backends.register(Scheme::S3, move |_, _| Ok(bucket.clone()));
        let archives = Archives::new(platform.places.clone());
        archives.register(&backends);
        let ops = bex_ops::Engine::new(bex_ops::Setup::new(backends.clone(), &platform, None));
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
        });
        let services = BrowserServices {
            dirs: DirEngine::new(backends.clone(), Arc::new(NaturalKeyer)),
            settings: cx.update(|cx| AppSettings::store(cx)),
            state: cx.update(|cx| AppState::store(cx)),
            views: store.store(),
            platform,
            backends,
            ops,
            archives,
        };
        let ahead = if ahead {
            let (settings, views) = (services.settings.get(), services.views.get());
            let place = at(folder);
            let (platform, dirs) = (&services.platform, &services.dirs);
            let (mut ahead, places) = Ahead::start(platform, dirs, &settings, &views, Some(&place));
            places();
            let rows = ahead.first_rows(std::future::pending());
            cx.foreground_executor().block_on(rows);
            ahead
        } else {
            Ahead::default()
        };
        cx.update(|cx| {
            ahead.hand_over(cx);
            crate::init(services, cx);
        });
        let request = WindowRequest {
            tabs: vec![TabRequest::new(crate::KIND).location(at(folder))],
            ..WindowRequest::default()
        };
        let opening = cx.update(|cx| open_window(request, cx));
        cx.run_until_parked();
        let window = cx
            .foreground_executor()
            .block_on(opening)
            .expect("the window opens");
        let workbench = window.root(cx).expect("it has a workbench");
        let tab = workbench.read_with(cx, |workbench, _| {
            let view = workbench.active_tab().expect("a tab").view();
            view.downcast::<FilesTab>().expect("a files tab")
        });
        let handle: AnyWindowHandle = window.into();
        let mut cx = VisualTestContext::from_window(handle, cx);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1200.), px(800.)));
        let mut fixture = Self {
            cx,
            workbench,
            tab,
            disk,
            _data: data,
        };
        fixture.loaded();
        fixture
    }

    /// Draws what is waiting.
    fn settle(&mut self) {
        for _ in 0..200 {
            self.cx.run_until_parked();
            if !self.cx.platform_window().simulate_scheduled_frame() {
                return;
            }
            self.cx.scheduler().advance_clock(Duration::from_millis(16));
        }
        panic!("the window never comes to rest");
    }

    /// Waits for threads until something is true.
    fn until(&mut self, what: &str, mut is: impl FnMut(&FilesTab) -> bool) {
        for _ in 0..4000 {
            self.settle();
            if self.tab.read_with(&self.cx, |tab, _| is(tab)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("never happens: {what}");
    }

    /// Waits until the folder is complete.
    fn loaded(&mut self) {
        self.until("the folder is loaded", |tab| {
            tab.listing.as_ref().is_none_or(|listing| {
                tab.old.is_none() && listing.is_finished() && listing.snapshot.sequence() > 0
            })
        });
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn listing<T>(&mut self, read: impl FnOnce(&Listing) -> T) -> T {
        self.tab.read_with(&self.cx, |tab, _| {
            read(tab.listing.as_ref().expect("a folder"))
        })
    }

    fn names(&mut self) -> Vec<String> {
        self.listing(|listing| {
            let rows = listing.snapshot.rows(0..listing.snapshot.len());
            rows.map(|item| item.name.display().into_owned()).collect()
        })
    }

    fn selected(&mut self) -> Vec<String> {
        self.listing(|listing| {
            let rows = listing.selection.selected_rows(&listing.snapshot);
            rows.map(|item| item.name.display().into_owned()).collect()
        })
    }

    fn focused(&mut self) -> String {
        self.listing(|listing| {
            let slot = listing.selection.focus().expect("something is focused");
            let item = listing.snapshot.item(slot).expect("it is there");
            item.name.display().into_owned()
        })
    }

    fn place(&mut self) -> String {
        self.tab
            .read_with(&self.cx, |tab, _| tab.place().to_string())
    }

    fn row(&mut self, row: usize) -> Point<Pixels> {
        let bounds = self
            .tab
            .read_with(&self.cx, |tab, _| tab.row_bounds(row))
            .expect("the list is there");
        point(bounds.left() + px(20.), bounds.center().y)
    }

    fn click(&mut self, row: usize, modifiers: Modifiers) {
        let at = self.row(row);
        self.cx.simulate_click(at, modifiers);
        self.settle();
    }

    fn act_refresh(&mut self) {
        let tab = self.tab.clone();
        self.cx
            .update(|_, cx| tab.update(cx, |tab, cx| tab.refresh(cx)));
        self.settle();
    }

    fn navigate(&mut self, to: NavigateTo) {
        let tab = self.tab.clone();
        self.cx
            .update(|window, cx| tab.update(cx, |tab, cx| tab.navigate(to, window, cx)));
        self.loaded();
    }

    fn status(&mut self) -> Vec<String> {
        let texts = self.tab.read_with(&self.cx, |tab, cx| tab.status(cx));
        texts
            .into_iter()
            .map(|text| text.text.to_string())
            .collect()
    }

    /// Whether a row is completely on the screen.
    fn is_visible(&mut self, row: usize) -> bool {
        self.tab.read_with(&self.cx, |tab, _| {
            let listing = tab.listing.as_ref().expect("a folder");
            let (first, last) = crate::keys::visible_rows(listing);
            (first..=last).contains(&row)
        })
    }
}

/// Folders `sub` and `Zoo`, and files `a.txt` to `j.txt`.
fn small(disk: &MemBackend) {
    disk.add_dir(&at(r"C:\work\sub"));
    disk.add_dir(&at(r"C:\work\Zoo"));
    for letter in 'a'..='j' {
        disk.add_file(&at(&format!(r"C:\work\{letter}.txt")), vec![0; 1000]);
    }
}

fn ctrl() -> Modifiers {
    Modifiers::control()
}

fn shift() -> Modifiers {
    Modifiers::shift()
}

#[gpui::test]
fn the_palette_knows_new_folder_by_its_whole_name(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.keys("ctrl-shift-p");
    f.cx.simulate_input("new folder");
    f.keys("enter");
    f.until("the folder is there", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.snapshot.len() == 13)
    });
    assert!(f.names().contains(&"New folder".to_owned()));

    // Under "New" the menu has said the first word already.
    let workbench = f.workbench.clone();
    let entries = f.cx.update(|window, cx| {
        let scope = workbench.read(cx).command_scope(window, cx);
        crate::context_menu::new_menu(&scope, cx)
    });
    let Some(MenuEntry::Item(item)) = entries.first() else {
        panic!("the menu is empty");
    };
    assert_eq!(
        (item.id().as_ref(), item.name().as_ref()),
        ("newfolder", "Folder")
    );
}

#[gpui::test]
fn a_new_folder_has_focus_but_no_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    assert_eq!(f.names()[..3], ["sub", "Zoo", "a.txt"]);
    assert_eq!(f.status(), ["12 items"]);
    assert!(f.selected().is_empty());
    assert_eq!(f.focused(), "sub");
    f.keys("down");
    assert_eq!(
        f.selected(),
        ["sub"],
        "the first Down selects the first item"
    );
    f.keys("down");
    assert_eq!(f.selected(), ["Zoo"]);
    assert_eq!(f.status(), ["12 items", "1 item selected"]);
}

/// The preview adds up what is selected, and asks again only when it is told to.
#[gpui::test]
fn another_size_of_any_selected_file_is_told(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.keys("end shift-up shift-up");
    assert_eq!(f.selected(), ["h.txt", "i.txt", "j.txt"]);
    let told = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = told.clone();
    let tab = f.tab.clone();
    let _follow = f.cx.update(|_, cx| {
        cx.subscribe(&tab, move |_, event, _| {
            if matches!(event, bex_workbench::TabEvent::Selection) {
                count.set(count.get() + 1);
            }
        })
    });
    // Not the one with the focus.
    assert_eq!(f.focused(), "h.txt");
    f.disk.add_file(&at(r"C:\work\j.txt"), vec![0; 5000]);
    f.act_refresh();
    f.until("the new size is here", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing.selection.summary(&listing.snapshot).bytes == 7000
    });
    assert_eq!(told.get(), 1);
    // Nothing is said when it is the same.
    f.act_refresh();
    f.loaded();
    assert_eq!(told.get(), 1);
}

#[gpui::test]
fn arrows_with_every_modifier(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.keys("down down down"); // a.txt
    f.keys("shift-down shift-down");
    assert_eq!(f.selected(), ["a.txt", "b.txt", "c.txt"]);
    f.keys("shift-up");
    assert_eq!(f.selected(), ["a.txt", "b.txt"], "the range shrinks again");
    assert_eq!(f.status()[1], "2 items selected, 1.95 KB");
    f.keys("ctrl-down ctrl-down");
    assert_eq!(
        f.selected(),
        ["a.txt", "b.txt"],
        "Ctrl moves only the keyboard"
    );
    assert_eq!(f.focused(), "d.txt");
    f.keys("ctrl-space");
    assert_eq!(f.selected(), ["a.txt", "b.txt", "d.txt"]);
    f.keys("ctrl-shift-down");
    assert_eq!(f.selected(), ["a.txt", "b.txt", "d.txt", "e.txt"]);
    f.keys("ctrl-space");
    assert_eq!(f.selected(), ["a.txt", "b.txt", "d.txt"]);
    f.keys("space");
    assert_eq!(
        f.selected(),
        ["a.txt", "b.txt", "d.txt", "e.txt"],
        "Space adds"
    );
    f.keys("home");
    assert_eq!(f.selected(), ["sub"]);
    f.keys("shift-end");
    assert_eq!(f.selected().len(), 12);
    f.keys("end up");
    assert_eq!(f.selected(), ["i.txt"]);
    f.keys("ctrl-a");
    assert_eq!(f.selected().len(), 12);
    assert_eq!(f.focused(), "i.txt", "Ctrl+A leaves the focus");
    assert_eq!(f.status()[1], "12 items selected, 9.76 KB+");
}

#[gpui::test]
fn the_mouse_selects(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(3, Modifiers::none());
    assert_eq!(f.selected(), ["b.txt"]);
    f.click(5, ctrl());
    assert_eq!(f.selected(), ["b.txt", "d.txt"]);
    f.click(7, shift());
    assert_eq!(f.selected(), ["d.txt", "e.txt", "f.txt"], "from the anchor");
    f.click(3, ctrl());
    f.click(
        4,
        Modifiers {
            shift: true,
            ..ctrl()
        },
    );
    assert_eq!(f.selected(), ["b.txt", "c.txt", "d.txt", "e.txt", "f.txt"]);

    // Pressing one of several waits for the button to come up: it could be a drag.
    let at = f.row(5);
    f.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    f.settle();
    assert_eq!(f.selected().len(), 5);
    f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    f.settle();
    assert_eq!(f.selected(), ["d.txt"]);

    let empty = f.row(20);
    f.cx.simulate_click(empty, ctrl());
    f.settle();
    assert_eq!(
        f.selected(),
        ["d.txt"],
        "Ctrl on empty space changes nothing"
    );
    f.cx.simulate_click(empty, Modifiers::none());
    f.settle();
    assert!(f.selected().is_empty());
    assert_eq!(f.focused(), "d.txt", "the focus stays");
}

#[gpui::test]
fn a_rectangle_selects_what_it_touches(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let from = f.row(20) + point(px(300.), px(0.));
    let to = f.row(9) + point(px(500.), px(0.));
    f.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    f.settle();
    f.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    f.settle();
    assert_eq!(f.selected(), ["h.txt", "i.txt", "j.txt"]);
    let back = f.row(11) + point(px(500.), px(0.));
    f.cx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
    f.settle();
    assert_eq!(f.selected(), ["j.txt"]);
    f.keys("escape");
    assert!(
        f.selected().is_empty(),
        "Esc brings the earlier selection back"
    );
}

#[gpui::test]
fn ctrl_drags_a_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let drag = |f: &mut Fixture, row: usize| {
        let at = f.row(row);
        f.cx.simulate_mouse_down(at, MouseButton::Left, ctrl());
        f.settle();
        let held = f.selected();
        f.cx.simulate_mouse_move(at + point(px(9.), px(3.)), MouseButton::Left, ctrl());
        f.settle();
        f.cx.simulate_mouse_up(at + point(px(9.), px(3.)), MouseButton::Left, ctrl());
        f.settle();
        held
    };
    f.click(3, Modifiers::none());
    assert_eq!(drag(&mut f, 3), ["b.txt"], "nothing to drag otherwise");
    assert_eq!(
        f.selected(),
        ["b.txt"],
        "and it stays selected after the drag"
    );
    f.click(5, ctrl());
    f.click(7, ctrl());
    assert_eq!(drag(&mut f, 5), ["b.txt", "d.txt", "f.txt"]);
    assert_eq!(f.selected(), ["b.txt", "d.txt", "f.txt"]);
    // Without a drag it is a click, and takes the item out.
    f.click(5, ctrl());
    assert_eq!(f.selected(), ["b.txt", "f.txt"]);
    f.click(5, ctrl());
    assert_eq!(f.selected(), ["b.txt", "d.txt", "f.txt"], "and in again");
}

#[gpui::test]
fn a_tap_and_a_quick_drag(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let none = Modifiers::none();
    f.click(3, none);
    f.click(5, ctrl());
    // Down and up again before the next frame, as touchpads do it.
    let tap = f.row(5);
    f.cx.simulate_mouse_down(tap, MouseButton::Left, none);
    f.cx.simulate_mouse_up(tap, MouseButton::Left, none);
    f.settle();
    assert_eq!(f.selected(), ["d.txt"]);
    // The first move is far away already.
    let from = f.row(2) + point(px(400.), px(0.));
    let to = f.row(4) + point(px(500.), px(0.));
    f.cx.simulate_mouse_down(from, MouseButton::Left, none);
    f.cx.simulate_mouse_move(to, MouseButton::Left, none);
    assert!(
        f.tab
            .read_with(&f.cx, |tab, _| tab.pointer.marquee.is_some())
    );
    f.settle();
    f.cx.simulate_mouse_up(to, MouseButton::Left, none);
    f.settle();
    assert_eq!(f.selected(), ["a.txt", "b.txt", "c.txt"]);
}

#[gpui::test]
fn many_are_asked_about_before_they_open(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 10..30 {
            disk.add_dir(&at(&format!(r"C:\work\{index}")));
        }
    });
    let tabs = |f: &Fixture| {
        f.workbench
            .read_with(&f.cx, |workbench, _| workbench.tabs().len())
    };
    f.keys("ctrl-a enter");
    assert!(f.cx.debug_bounds("dialog.open_many").is_some());
    assert_eq!(tabs(&f), 1);
    f.keys("escape");
    assert_eq!((tabs(&f), f.selected().len()), (1, 20));
    f.keys("home shift-down shift-down enter");
    assert!(f.cx.debug_bounds("dialog.open_many").is_none());
    assert!(tabs(&f) > 1, "a few just open");
}

#[gpui::test]
fn ctrl_draws_a_rectangle_from_a_row(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.click(2, Modifiers::none());
    // From the empty part of a row: that row turns around once, and not twice.
    let from = f.row(5) + point(px(300.), px(0.));
    f.cx.simulate_mouse_down(from, MouseButton::Left, ctrl());
    f.settle();
    let to = f.row(6) + point(px(400.), px(0.));
    f.cx.simulate_mouse_move(to, MouseButton::Left, ctrl());
    f.settle();
    f.cx.simulate_mouse_up(to, MouseButton::Left, ctrl());
    f.settle();
    assert_eq!(f.selected(), ["a.txt", "d.txt", "e.txt"]);
}

#[gpui::test]
fn the_click_that_brings_the_window_only_does_that(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let wait = |f: &mut Fixture, time: u64| {
        f.cx.scheduler().advance_clock(Duration::from_millis(time));
        f.settle();
    };
    f.click(3, Modifiers::none());
    wait(&mut f, 1000);
    f.cx.deactivate_window();
    f.settle();
    let edited = |f: &mut Fixture| f.tab.read_with(&f.cx, |tab, _| tab.renaming.is_some());
    // Windows says that the window is in front just before the button, or just after it.
    f.cx.update(|window, _| window.activate_window());
    f.settle();
    f.click(3, Modifiers::none());
    wait(&mut f, 1000);
    assert!(!edited(&mut f));
    f.cx.deactivate_window();
    f.settle();
    let at = f.row(3);
    f.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    f.cx.update(|window, _| window.activate_window());
    f.settle();
    f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    wait(&mut f, 1000);
    assert!(!edited(&mut f));
    f.click(3, Modifiers::none());
    wait(&mut f, 1000);
    assert!(edited(&mut f), "the next click is the one that renames");
}

#[gpui::test]
fn the_wheel_goes_by_rows(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 100..300 {
            disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![]);
        }
    });
    let at = f.row(3);
    let before = f.row(50);
    let turn = |f: &mut Fixture, delta| {
        f.cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta,
            ..Default::default()
        });
        f.settle();
    };
    turn(&mut f, gpui::ScrollDelta::Lines(point(0., -3.)));
    let rows = (before.y - f.row(50).y) / (f.row(1).y - f.row(0).y);
    assert!(
        (rows - 3.).abs() < 0.01,
        "three lines are three rows: {rows}"
    );
    let before = f.row(50);
    turn(&mut f, gpui::ScrollDelta::Pixels(point(px(0.), px(-10.))));
    assert_eq!(before.y - f.row(50).y, px(10.), "a touchpad is exact");
}

#[gpui::test]
fn typing_finds_names(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for name in [
            "apple",
            "apricot",
            "Banana",
            "new folder",
            "new file",
            "Éclair",
        ] {
            disk.add_file(&at(&format!(r"C:\work\{name}")), vec![]);
        }
    });
    let wait = |f: &mut Fixture| {
        f.cx.scheduler().advance_clock(Duration::from_millis(1100));
        f.settle();
    };
    f.keys("a");
    assert_eq!(f.selected(), ["apple"]);
    f.keys("a");
    assert_eq!(f.selected(), ["apricot"], "the same letter goes on");
    f.keys("a");
    assert_eq!(f.selected(), ["apple"], "and around");
    wait(&mut f);
    f.keys("a p r");
    assert_eq!(f.selected(), ["apricot"]);
    f.keys("x");
    assert_eq!(f.selected(), ["apricot"], "no match, nothing moves");
    wait(&mut f);
    f.keys("n e w space f o");
    assert_eq!(
        f.selected(),
        ["new folder"],
        "a space is a letter in between"
    );
    wait(&mut f);
    f.keys("e");
    assert_eq!(f.selected(), ["Éclair"], "accents don't matter");
}

#[gpui::test]
fn typing_doubled_letters(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for name in [
            "1.txt", "10.txt", "1100.txt", "aardvark", "abacus", "arc", "dad", "ddx",
        ] {
            disk.add_file(&at(&format!(r"C:\work\{name}")), vec![]);
        }
    });
    for (typed, found) in [
        ("1 1 0 0", "1100.txt"),
        ("a a r", "aardvark"),
        ("d d x", "ddx"),
        ("a r c", "arc"),
        ("a", "aardvark"),
        ("a a a", "aardvark"),
        ("a a", "arc"),
    ] {
        f.keys(typed);
        assert_eq!(f.selected(), [found], "{typed}");
        f.cx.scheduler().advance_clock(Duration::from_millis(1100));
        f.settle();
    }
}

#[gpui::test]
fn going_places_and_back(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.add_file(&at(r"C:\work\Zoo\lion.txt"), vec![]);
        disk.add_file(&at(r"C:\work\Zoo\tiger.txt"), vec![]);
    });
    f.keys("down down enter");
    f.loaded();
    assert_eq!(f.place(), r"C:\work\Zoo");
    assert_eq!(f.names(), ["lion.txt", "tiger.txt"]);
    assert!(f.selected().is_empty());
    f.keys("end");
    f.keys("backspace");
    f.loaded();
    assert_eq!(f.place(), r"C:\work");
    assert_eq!(f.selected(), ["Zoo"], "what was selected is selected again");
    f.keys("alt-right");
    f.loaded();
    assert_eq!(f.selected(), ["tiger.txt"]);
    f.keys("alt-up");
    f.loaded();
    assert_eq!(
        (f.place(), f.selected()),
        (r"C:\work".into(), vec!["Zoo".into()])
    );
    f.keys("alt-up");
    f.loaded();
    assert_eq!(
        (f.place(), f.selected()),
        (r"C:\".into(), vec!["work".into()])
    );
    f.navigate(NavigateTo::Up);
    assert_eq!(f.place(), "This PC");
    f.navigate(NavigateTo::Up);
    assert_eq!(f.place(), "Home");
    f.navigate(NavigateTo::Back);
    f.navigate(NavigateTo::Back);
    assert_eq!(f.place(), r"C:\");
    let at = f.row(0);
    f.cx.simulate_event(gpui::MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    f.loaded();
    assert_eq!(f.place(), r"C:\work", "a double click opens");
}

/// What a double-click in the preview's list asks for.
#[gpui::test]
fn an_item_from_the_preview_opens_in_this_tab(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.add_file(&at(r"C:\work\Zoo\big cats\lion.txt"), vec![]);
    });
    let tab = f.tab.clone();
    let item = bex_workbench::SelectedItem {
        location: at(r"C:\work\Zoo\big cats"),
        entry: Entry::folder("big cats"),
    };
    f.cx.update(|window, cx| tab.update(cx, |tab, cx| tab.open_item(item, window, cx)));
    f.loaded();
    assert_eq!(f.place(), r"C:\work\Zoo\big cats");
    assert_eq!(f.names(), ["lion.txt"]);
    f.navigate(NavigateTo::Back);
    assert_eq!(f.place(), r"C:\work");
}

#[gpui::test]
fn a_reopened_tab_has_its_history(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.add_dir(&at(r"C:\work\Zoo\cats"));
    });
    for place in [r"C:\work\Zoo", r"C:\work\Zoo\cats"] {
        f.tab
            .update(&mut f.cx, |tab, cx| tab.go(at(place), None, cx));
        f.loaded();
    }
    f.navigate(NavigateTo::Back);
    f.keys("ctrl-t ctrl-1");
    let closed = f.tab.entity_id();
    f.keys("ctrl-w ctrl-shift-t");
    f.tab = f.workbench.read_with(&f.cx, |workbench, _| {
        let view = workbench.active_tab().expect("a tab").view();
        view.downcast::<FilesTab>().expect("a files tab")
    });
    assert_ne!(f.tab.entity_id(), closed);
    f.loaded();
    assert_eq!(f.place(), r"C:\work\Zoo");
    f.keys("alt-right");
    f.loaded();
    assert_eq!(f.place(), r"C:\work\Zoo\cats");
    f.keys("alt-left alt-left");
    f.loaded();
    assert_eq!(f.place(), r"C:\work");
    let navigation = f.tab.read_with(&f.cx, |tab, cx| tab.navigation(cx));
    assert!(!navigation.back && navigation.forward);
}

#[gpui::test]
fn a_damaged_history_is_left_out(cx: &mut TestAppContext) {
    use gpui::AppContext as _;

    let mut f = Fixture::new(cx, r"C:\work", small);
    let zoo = at(r"C:\work\Zoo");
    let (work, there) = (at(r"C:\work").to_key(), zoo.to_key());
    for state in [
        json!({ "history": [work, there], "current": 7 }),
        json!({ "history": [work, there], "current": 0 }), // another place than the one of the tab
        json!({ "history": [work, 5], "current": 1 }),
        json!({ "history": "nothing", "current": -1 }),
        json!("nonsense"),
    ] {
        let request = TabRequest::new(crate::KIND)
            .location(zoo.clone())
            .state(state.clone());
        let workbench = f.workbench.downgrade();
        let tab =
            f.cx.update(|window, cx| cx.new(|cx| FilesTab::new(&request, workbench, window, cx)));
        let (place, navigation) =
            tab.read_with(&f.cx, |tab, cx| (tab.place().clone(), tab.navigation(cx)));
        assert_eq!(place, zoo, "{state}");
        assert!(!navigation.back && !navigation.forward, "{state}");
    }
}

#[gpui::test]
fn sorting_keeps_the_selection(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for (name, size) in [("a", 1), ("b", 30), ("c", 20)] {
            disk.add_file(&at(&format!(r"C:\work\{name}")), vec![0; size]);
        }
    });
    f.click(0, Modifiers::none());
    let header = f.cx.debug_bounds("files.header.size").expect("a header");
    f.cx.simulate_click(header.center(), Modifiers::none());
    f.until("largest first", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing
            .snapshot
            .row(0)
            .is_some_and(|item| item.name.display() == "b")
    });
    assert_eq!(f.names(), ["b", "c", "a"]);
    assert_eq!(f.selected(), ["a"]);
    let tab = f.tab.clone();
    let view = tab.read_with(&f.cx, |tab, _| tab.view());
    assert!(view.sort.descending);
}

#[gpui::test]
fn another_order_starts_at_the_top(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 100..300 {
            let size = if index == 200 { 0 } else { index };
            disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![0; size]);
        }
    });
    let sort = |f: &mut Fixture, column: &str, first: &str| {
        let header = f.cx.debug_bounds(match column {
            "size" => "files.header.size",
            _ => "files.header.name",
        });
        let header = header.expect("a header");
        f.cx.simulate_click(header.center(), Modifiers::none());
        f.until("the new order", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            let row = listing.snapshot.row(0);
            row.is_some_and(|item| item.name.display() == first)
        });
    };
    f.keys("end home");
    f.keys("ctrl-end ctrl-space ctrl-space"); // the last one has the focus, and nothing is selected
    assert!(!f.is_visible(0));
    f.tab.update(&mut f.cx, |tab, cx| tab.select_none(cx));
    sort(&mut f, "size", "299.txt");
    assert!(f.is_visible(0), "the largest are what was asked for");
    // What is selected stays in sight.
    f.keys("home");
    sort(&mut f, "size", "200.txt");
    assert!(f.is_visible(199) && !f.is_visible(0));
}

#[test]
fn many_names_are_found_in_one_walk() {
    const FILES: usize = 50_000;
    let backends = Backends::new();
    let disk = MemBackend::new();
    disk.add_dir(&at(r"C:\work"));
    let shared: Arc<dyn bex_core::backend::Backend> = Arc::new(disk);
    backends.register(Scheme::Local, move |_, _| Ok(shared.clone()));
    let engine = DirEngine::new(backends, Arc::new(NaturalKeyer));
    let dir = engine.open(at(r"C:\work"), Default::default(), || {});
    let name = |index: usize| Name::from(format!("File {index}.txt").as_str());
    let filled = |rows: usize| {
        for _ in 0..5000 {
            let snapshot = dir.snapshot();
            if *snapshot.state() == LoadState::Done && snapshot.len() == rows {
                return snapshot;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the folder never has {rows} rows");
    };
    filled(0);
    let add = |from: usize, to: usize| {
        let entries = (from..to).map(|index| Entry::file(name(index), 1));
        dir.apply(entries.map(bex_core::dir::Change::Added).collect());
    };
    add(0, FILES);
    let snapshot = filled(FILES);
    let names: Vec<Name> = (0..FILES).map(name).collect();
    let started = std::time::Instant::now();
    let rows = crate::work::rows_of(&snapshot, &names, FILES - 1).expect("all are there");
    assert!(rows.iter().copied().eq(0..FILES));
    let slots: Vec<_> = snapshot.slots().to_vec();
    assert!(crate::work::shows_any(&snapshot, &slots));
    // The last one is still missing: it says so without looking for the others.
    let mut more = names.clone();
    more.push(Name::from("not yet.txt"));
    assert_eq!(crate::work::rows_of(&snapshot, &more, FILES), Err(FILES));
    more.swap(7, FILES);
    more.truncate(FILES);
    assert_eq!(crate::work::rows_of(&snapshot, &more, 3), Err(7));
    // One was there before, in another spelling.
    let mut other = names;
    other[5] = Name::from("FILE 5.TXT");
    let rows = crate::work::rows_of(&snapshot, &other, 0).expect("all are there");
    assert_eq!(rows.len(), FILES);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
}

#[gpui::test]
fn a_line_between_columns_is_dragged(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let width = |f: &mut Fixture, id: &'static str| f.cx.debug_bounds(id).expect(id).size.width;
    let sort = |f: &Fixture| f.tab.read_with(&f.cx, |tab, _| tab.view().sort);
    let before = sort(&f);
    let header = f.cx.debug_bounds("files.header.name").expect("a header");
    let line = point(header.right(), header.center().y);
    f.cx.simulate_mouse_down(line, MouseButton::Left, Modifiers::none());
    f.settle();
    let to = line - point(px(100.), px(0.));
    f.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    f.settle();
    let narrower = header.size.width - px(100.);
    assert_eq!(width(&mut f, "files.row:2.name"), narrower);
    f.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    f.settle();
    assert_eq!(sort(&f), before, "that was no click on a header");
    assert_eq!(width(&mut f, "files.header.name"), narrower);
    assert_eq!(width(&mut f, "files.row:2.name"), narrower);
    assert_eq!(width(&mut f, "files.row:2.modified"), px(156.));

    // The folder remembers it, and others are as they were.
    f.navigate(NavigateTo::Up);
    assert_ne!(width(&mut f, "files.row:0.name"), narrower);
    f.navigate(NavigateTo::Back);
    assert_eq!(width(&mut f, "files.row:2.name"), narrower);

    // A double click makes it as wide as its names.
    let header = f.cx.debug_bounds("files.header.name").expect("a header");
    let line = point(header.right(), header.center().y);
    for count in 1..=2 {
        f.cx.simulate_event(MouseDownEvent {
            position: line,
            button: MouseButton::Left,
            click_count: count,
            ..Default::default()
        });
        f.cx.simulate_event(MouseUpEvent {
            position: line,
            button: MouseButton::Left,
            click_count: count,
            ..Default::default()
        });
    }
    f.settle();
    assert_eq!(
        width(&mut f, "files.header.name"),
        px(160.),
        "short names, and no name column is narrower than this"
    );
}

#[gpui::test]
fn a_name_is_dragged_at_any_width(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    for width in [1200., 760., 640.] {
        f.cx.simulate_resize(size(px(width), px(600.)));
        f.settle();
        f.keys("home");
        let at = f.row(4);
        f.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        f.settle();
        let on_item = f.tab.read_with(&f.cx, |tab, _| {
            tab.pointer
                .press
                .as_ref()
                .is_some_and(|press| press.on_item)
        });
        assert!(on_item, "the name in a window of {width}");
        f.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        f.settle();
    }
}

#[gpui::test]
fn a_full_list_leaves_room_for_its_folder(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 100..300 {
            disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![]);
        }
    });
    f.click(3, Modifiers::none());
    assert_eq!(f.selected(), ["103.txt"]);
    let row = f.cx.debug_bounds("files.row:5").expect("a row");
    let beside = point(row.right() + px(12.), row.center().y);
    assert_eq!(f.tab.read_with(&f.cx, |tab, _| tab.row_at(beside)), None);
    f.cx.simulate_click(beside, Modifiers::none());
    f.settle();
    assert!(f.selected().is_empty(), "a click beside the columns");
    let last = point(row.right() - px(4.), row.center().y);
    assert_eq!(f.tab.read_with(&f.cx, |tab, _| tab.row_at(last)), Some(5));
}

/// The workbench puts a card below the list, and says so before the list is less high.
#[gpui::test]
fn the_focused_row_stays_above_what_comes_from_below(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 100..300 {
            disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![]);
        }
    });
    let height = f.listing(|list| list.scroll.0.borrow().base_handle.bounds().size.height);
    let row_height = f.listing(|list| list.lines.height);
    let last_row = (height / row_height) as usize - 1;
    let mut shrinks_at = |row: usize, scrolled: bool| {
        f.cx.simulate_resize(size(px(1200.), px(800.)));
        f.settle();
        f.keys("home");
        for _ in 0..row {
            f.keys("down");
        }
        if scrolled {
            f.listing(|list| {
                list.scroll
                    .scroll_to_item_strict(150, gpui::ScrollStrategy::Top)
            });
            f.tab.update(&mut f.cx, |_, cx| cx.notify());
            f.settle();
        }
        let tab = f.tab.clone();
        tab.update(&mut f.cx, |tab, cx| tab.keep_focused_in_view(cx));
        f.cx.simulate_resize(size(px(1200.), px(720.)));
        f.settle();
        let (list, top) = f.listing(|list| {
            let handle = list.scroll.0.borrow().base_handle.clone();
            (handle.bounds(), -handle.offset().y)
        });
        (top, row_height * (row + 1) as f32 - top <= list.size.height)
    };
    assert_eq!(shrinks_at(1, false), (px(0.), true), "nothing moves");
    let last = shrinks_at(last_row, false);
    assert!(last.0 > px(0.) && last.1, "{last:?}");
    let away = shrinks_at(1, true);
    assert!(away.0 > px(1000.), "what is out of sight stays there");
}

#[gpui::test]
fn columns_that_do_not_fit_are_scrolled_to(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    let mut view = f.tab.read_with(&f.cx, |tab, _| tab.view());
    let column = |(id, width): (&str, f32)| bex_settings::Column {
        id: id.into(),
        width,
    };
    view.columns = [
        ("name", 500.),
        ("modified", 156.),
        ("type", 700.),
        ("size", 92.),
    ]
    .map(column)
    .to_vec();
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.set_view(view, cx)));
    f.settle();
    f.keys("down");
    let list = f.cx.debug_bounds("files").expect("a list");
    let size_ends = |f: &mut Fixture| f.cx.debug_bounds("files.row:2.size").expect("it").right();
    assert!(size_ends(&mut f) > list.right());
    for _ in 0..40 {
        f.keys("right");
    }
    assert!(
        size_ends(&mut f) < list.right(),
        "Right leads to the last column"
    );
    let header = f.cx.debug_bounds("files.header.size").expect("a header");
    assert_eq!(header.right(), size_ends(&mut f), "the header goes along");
    assert_eq!(f.selected(), ["sub"], "Left and Right select nothing");
    // What is under the pointer is still found.
    let at = point(header.center().x, f.row(4).y);
    assert_eq!(f.tab.read_with(&f.cx, |tab, _| tab.row_at(at)), Some(4));
}

#[gpui::test]
fn changes_keep_selection_and_place(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 100..300 {
            disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![]);
        }
    });
    f.keys("end");
    assert_eq!(f.selected(), ["299.txt"]);
    let before = f.row(199);
    f.disk.add_file(&at(r"C:\work\000.txt"), vec![]);
    f.keys("f5");
    f.until("the new file is there", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.snapshot.len() == 201)
    });
    assert_eq!(f.selected(), ["299.txt"]);
    let after = f.row(200);
    assert!((before.y - after.y).abs() < px(0.5), "{before:?} {after:?}");
}

#[gpui::test]
fn pages_go_to_the_edge_first(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        for index in 0..500 {
            disk.add_file(&at(&format!(r"C:\work\{index:04}.txt")), vec![]);
        }
    });
    f.keys("down pagedown");
    let first: usize = f.focused()[..4].parse().expect("a number");
    assert!(
        first > 10 && f.is_visible(0),
        "the edge of what is visible: {first}"
    );
    f.keys("pagedown");
    let second: usize = f.focused()[..4].parse().expect("a number");
    assert_eq!(second, first * 2, "one screen less one row");
    assert!(f.is_visible(second));
    f.keys("pageup");
    let third: usize = f.focused()[..4].parse().expect("a number");
    assert_eq!(third, second - first);
    f.keys("end");
    assert!(f.is_visible(499));
}

#[gpui::test]
fn what_an_empty_list_says(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work\sub", |disk| {
        small(disk);
        disk.add_dir(&at(r"C:\locked"));
        disk.refuse(&at(r"C:\locked"), Some(ErrorKind::AccessDenied));
        disk.add_file(&at(r"C:\work\Zoo\one"), vec![]);
        disk.edit(&at(r"C:\work\Zoo\one"), |entry| entry.attrs = Attrs::HIDDEN);
    });
    let message = |f: &mut Fixture| {
        f.tab.read_with(&f.cx, |tab, cx| {
            let listing = tab.listing.as_ref().expect("a folder");
            crate::messages::message(listing, tab.slow, None, cx).map(|message| message.text)
        })
    };
    assert_eq!(message(&mut f).as_deref(), Some("This folder is empty."));
    let go = |f: &mut Fixture, place: &str| {
        let (tab, place) = (f.tab.clone(), at(place));
        f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(place, None, cx)));
        f.loaded();
    };
    go(&mut f, r"C:\work\Zoo");
    assert_eq!(
        message(&mut f).as_deref(),
        Some("This folder has 1 hidden item.")
    );
    assert_eq!(f.status(), ["0 items, 1 hidden"]);
    let button =
        f.cx.debug_bounds("files.message.action:0")
            .expect("a button");
    f.cx.simulate_click(button.center(), Modifiers::none());
    f.until("the hidden item is there", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.snapshot.len() == 1)
    });
    go(&mut f, r"C:\locked");
    assert_eq!(
        message(&mut f).as_deref(),
        Some("You don't have permission to open this folder.")
    );
    go(&mut f, r"C:\gone");
    assert_eq!(
        message(&mut f).as_deref(),
        Some("\u{201C}gone\u{201D} isn't here any more.")
    );
}

#[gpui::test]
fn a_folder_that_never_answers_can_be_left(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", |disk| {
        small(disk);
        disk.add_dir(&at(r"C:\slow"));
    });
    let gate = f.disk.stall(Op::List, 1);
    let tab = f.tab.clone();
    f.cx.update(|_, cx| tab.update(cx, |tab, cx| tab.go(at(r"C:\slow"), None, cx)));
    f.settle();
    assert_eq!(f.place(), r"C:\slow", "address and title change at once");
    let wait = |f: &mut Fixture, time: u64| {
        f.cx.scheduler().advance_clock(Duration::from_millis(time));
        // The bar moves for as long as it is there, so the window does not come to rest.
        f.cx.run_until_parked();
        f.cx.platform_window().simulate_scheduled_frame();
        f.cx.run_until_parked();
    };
    wait(&mut f, 101);
    assert!(f.tab.read_with(&f.cx, |tab, _| tab.old.is_none()));
    wait(&mut f, 201);
    assert!(f.cx.debug_bounds("files.loading").is_some());
    f.keys("escape");
    f.until("it is stopped", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.is_finished())
    });
    assert!(f.cx.debug_bounds("files.loading").is_none());
    f.navigate(NavigateTo::Back);
    assert_eq!(f.names().len(), 12);
    gate.release();
}

#[gpui::test]
fn half_a_million_files(cx: &mut TestAppContext) {
    const FILES: usize = 500_000;
    // A folder that is watched isn't read again when the window comes to the front, which would take the files away.
    let (mut f, ..) = places::world(cx, r"C:\work", "C", false, |disk| {
        disk.add_dir(&at(r"C:\work"));
    });
    // Straight into the model: a disk in memory would take longer to fill than all the rest.
    let entries: Vec<Entry> = (0..FILES)
        .map(|index| Entry::file(Name::from(format!("file-{index:06}.txt").as_str()), 10))
        .collect();
    let dir = f.listing(|listing| listing.dir.clone());
    dir.apply(
        entries
            .into_iter()
            .map(bex_core::dir::Change::Added)
            .collect(),
    );
    f.until("all are there", |tab| {
        tab.listing
            .as_ref()
            .is_some_and(|listing| listing.snapshot.len() == FILES)
    });
    f.keys("end");
    assert_eq!(f.focused(), "file-499999.txt");
    assert!(f.is_visible(FILES - 1));
    f.keys("home");
    assert!(f.is_visible(0));
    let started = std::time::Instant::now();
    f.keys("ctrl-a");
    assert_eq!(f.listing(|listing| listing.selection.len()), FILES);
    assert_eq!(
        f.status()[1],
        format!("500,000 items selected, {}", "4.76 MB")
    );
    f.keys("f i l e - 4 0 0 0 0 0");
    assert_eq!(f.selected(), ["file-400000.txt"]);
    assert!(f.is_visible(400_000));
    f.keys("shift-end");
    assert_eq!(f.listing(|listing| listing.selection.len()), 100_000);
    f.keys("ctrl-home");
    assert!(f.is_visible(0));
    // A generous bound for a busy Mac: each of these draws a frame, and none may depend on the number of files much.
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

#[gpui::test]
fn the_tree_says_what_is_on_the_screen(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", small);
    f.keys("down");
    for id in [
        "files",
        "files.header.name",
        "files.header.modified",
        "files.header.type",
        "files.header.size",
        "files.row:0",
        "files.row:0.name",
        "files.row:2.modified",
        "files.row:2.type",
        "files.row:2.size",
    ] {
        assert!(f.cx.debug_bounds(id).is_some(), "{id}");
    }
    let _ = (Kind::File, &f.workbench);
}

/// Files that are changed, copied and deleted.
mod files {
    use std::{cell::RefCell, rc::Rc};

    use bex_core::path::LocalPath;
    use bex_platform::{DragState, DropAnswer, DropEffects, DropEvent};
    use bex_workbench::take_dropped_paths;
    use gpui::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, Pixels, Point, Render,
        Styled as _, Window, div,
    };

    use super::*;

    impl Fixture {
        fn types(&mut self, text: &str) {
            self.cx.simulate_input(text);
            self.settle();
        }

        fn field(&mut self) -> Option<(String, String)> {
            self.tab.read_with(&self.cx, |tab, cx| {
                let field = tab.renaming.as_ref()?.field.read(cx);
                Some((field.text().to_string(), field.selected_text().to_owned()))
            })
        }

        fn has(&mut self, name: &str) -> bool {
            self.names().iter().any(|there| there == name)
        }

        fn exists(&self, path: &str) -> bool {
            self.disk.stat(&at(path)).is_ok()
        }
    }

    #[gpui::test]
    fn a_name_is_edited_in_place(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.click(2, Modifiers::none());
        f.keys("f2");
        assert_eq!(f.field(), Some(("a.txt".into(), "a".into())));
        f.types("zebra");
        f.keys("enter");
        f.until("the name is saved", |tab| tab.renaming.is_none());
        f.until("the new name shows", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing
                .snapshot
                .find(bex_core::NameRef::new("zebra.txt"))
                .is_some()
        });
        assert!(f.exists(r"C:\work\zebra.txt") && !f.exists(r"C:\work\a.txt"));
        // It keeps its row and stays selected, and the list has the keyboard again.
        assert_eq!(f.names()[2], "zebra.txt");
        assert_eq!(f.selected(), ["zebra.txt"]);
        f.keys("down");
        assert_eq!(f.selected(), ["b.txt"]);
    }

    #[gpui::test]
    fn esc_keeps_the_name_and_tab_goes_on(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.click(2, Modifiers::none());
        f.keys("f2");
        f.types("nothing");
        f.keys("escape");
        assert_eq!(f.field(), None);
        assert!(f.exists(r"C:\work\a.txt"));
        f.keys("f2");
        f.types("first");
        f.keys("tab");
        f.until("the next one is edited", |tab| {
            tab.renaming
                .as_ref()
                .is_some_and(|renaming| tab.row_of_slot(renaming.slot) == Some(3))
        });
        assert_eq!(f.field(), Some(("b.txt".into(), "b".into())));
        assert!(f.exists(r"C:\work\first.txt"));
    }

    #[gpui::test]
    fn shift_tab_goes_back_and_f2_goes_round(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", |disk| {
            small(disk);
            disk.add_file(&at(r"C:\work\report.final.txt"), vec![]);
        });
        let edits = |row: usize| {
            move |tab: &FilesTab| {
                let renaming = tab.renaming.as_ref();
                renaming.is_some_and(|renaming| tab.row_of_slot(renaming.slot) == Some(row))
            }
        };
        f.click(3, Modifiers::none());
        f.keys("f2");
        f.types("beta");
        f.keys("shift-tab");
        f.until("the one above is edited", edits(2));
        assert_eq!(f.field(), Some(("a.txt".into(), "a".into())));
        assert!(f.exists(r"C:\work\beta.txt"));
        f.keys("escape");
        // At the ends there is nothing further: the name is saved, and that is all.
        f.click(0, Modifiers::none());
        f.keys("f2");
        f.keys("shift-tab");
        f.until("nothing is edited", |tab| tab.renaming.is_none());
        f.keys("end f2");
        assert_eq!(
            f.field(),
            Some(("report.final.txt".into(), "report.final".into()))
        );
        let mut parts = Vec::new();
        for _ in 0..3 {
            f.keys("f2");
            parts.extend(f.field().map(|field| field.1));
        }
        assert_eq!(parts, ["txt", "report.final.txt", "report.final"]);
        f.keys("tab");
        f.until("nothing is edited", |tab| tab.renaming.is_none());
    }

    #[gpui::test]
    fn names_that_cannot_be(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.click(2, Modifiers::none());
        f.keys("f2");
        // Refused characters never arrive.
        f.types("x");
        f.types("?");
        assert_eq!(f.field().map(|field| field.0), Some("x.txt".into()));
        f.keys("backspace");
        f.types("b");
        f.keys("enter");
        // `b.txt` is there already, so the field stays open.
        assert_eq!(f.field().map(|field| field.0), Some("b.txt".into()));
        assert!(f.exists(r"C:\work\a.txt"));
    }

    #[gpui::test]
    fn a_new_folder_wants_a_name(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.keys("ctrl-shift-n");
        f.until("the name is edited", |tab| tab.renaming.is_some());
        assert_eq!(f.field(), Some(("New folder".into(), "New folder".into())));
        f.types("reports");
        f.keys("enter");
        f.until("the name is saved", |tab| tab.renaming.is_none());
        assert!(f.exists(r"C:\work\reports"));
    }

    #[gpui::test]
    fn deleting_goes_on_with_the_next_item(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.click(4, Modifiers::none()); // c.txt
        f.click(5, ctrl()); // d.txt
        f.keys("shift-delete");
        // The question starts on Cancel.
        f.keys("enter");
        assert!(f.exists(r"C:\work\c.txt"));
        f.keys("shift-delete");
        f.keys("shift-tab"); // to "Delete permanently"
        f.keys("enter");
        f.until("they are gone", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.snapshot.len() == 10 && listing.selection.len() == 1
        });
        assert!(!f.exists(r"C:\work\c.txt") && !f.exists(r"C:\work\d.txt"));
        assert_eq!(f.selected(), ["e.txt"]);
    }

    /// Windows has no Recycle Bin there. One question says so before anything starts, and nothing asks again.
    #[gpui::test]
    fn deleting_on_a_share_is_for_good(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"\\nas\team\work", |disk| {
            for letter in 'a'..='j' {
                disk.add_file(&at(&format!(r"\\nas\team\work\{letter}.txt")), vec![0; 10]);
            }
        });
        f.keys("ctrl-a delete");
        f.keys("enter"); // starts on Cancel
        assert!(f.exists(r"\\nas\team\work\a.txt"));
        f.keys("delete");
        f.keys("shift-tab"); // to "Delete permanently"
        f.keys("enter");
        f.until("they are gone", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.snapshot.is_empty()
        });
        assert!(!f.exists(r"\\nas\team\work\a.txt") && !f.exists(r"\\nas\team\work\j.txt"));
        assert_eq!(f.status(), ["0 items"]);
    }

    /// The rows of a server are its shares. Del on one used to delete everything in it.
    #[gpui::test]
    fn shares_are_never_taken_away(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"\\nas", |disk| {
            for letter in 'a'..='j' {
                disk.add_file(&at(&format!(r"\\nas\team\{letter}.txt")), vec![0; 10]);
            }
        });
        assert_eq!(f.names(), ["team"]);
        f.click(0, Modifiers::none());
        assert_eq!(f.selected(), ["team"]);
        let enabled = |f: &mut Fixture, id: &str| {
            f.cx.update(|window, cx| {
                let workbench = Workbench::of(window, cx).expect("a workbench");
                let scope = workbench.read(cx).command_scope(window, cx);
                let command = bex_workbench::Command::find(id, cx).expect("the command");
                command.availability(&scope, cx).is_enabled()
            })
        };
        for id in [
            "files.cut",
            "files.rename",
            "files.delete",
            "files.delete_permanently",
            "files.paste",
            "files.new_folder",
        ] {
            assert!(!enabled(&mut f, id), "{id}");
        }
        for id in ["files.open", "files.copy", "files.copy_path"] {
            assert!(enabled(&mut f, id), "{id}");
        }
        // The keys don't ask whether the command is on. A question would start on Cancel, or be confirmed here.
        for keys in ["delete", "shift-delete", "ctrl-a delete"] {
            f.keys(keys);
            f.keys("shift-tab");
            f.keys("enter");
            f.settle();
        }
        assert!(f.exists(r"\\nas\team\a.txt") && f.exists(r"\\nas\team\j.txt"));
    }

    #[gpui::test]
    fn shares_are_not_cut_renamed_or_dragged_away(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"\\nas", |disk| {
            disk.add_file(&at(r"\\nas\team\a.txt"), vec![0; 10]);
        });
        f.click(0, Modifiers::none());
        f.keys("f2");
        assert!(f.field().is_none(), "no name to type");
        f.keys("ctrl-x");
        f.settle();
        let has_cut = f.cx.update(|_, cx| {
            let clipboard = crate::shared::Shared::of(cx).clipboard.clone();
            clipboard.read(cx).has_cut()
        });
        assert!(!has_cut);

        // From another program, onto a folder on the same share, where a drag would move.
        let mut f = Fixture::new(cx, r"\\nas\team", |disk| {
            disk.add_dir(&at(r"\\nas\team\sub"));
        });
        let scale = f.cx.update(|window, _| window.scale_factor());
        let row = f.row(0);
        let state = |shift| DragState {
            x: f32::from(row.x * scale) as i32,
            y: f32::from(row.y * scale) as i32,
            shift,
            ..DragState::default()
        };
        for path in [r"\\nas\other", r"D:\", r"\\nas"] {
            for shift in [false, true] {
                let answer = drag(
                    &mut f,
                    DropEvent::Enter {
                        paths: vec![LocalPath::parse(path).expect("a path")],
                        allowed: DropEffects::all(),
                        state: state(shift),
                    },
                );
                assert!(!answer.starts_with("Move"), "{path}: {answer}");
                drag(&mut f, DropEvent::Leave);
            }
        }
    }

    #[gpui::test]
    fn copies_arrive_and_are_selected(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        f.click(2, Modifiers::none());
        f.click(3, ctrl());
        f.keys("ctrl-c");
        // Into the same folder: new names, and no question.
        f.keys("ctrl-v");
        f.until("the copies are selected", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.snapshot.len() == 14 && listing.selection.len() == 2
        });
        assert_eq!(f.selected(), ["a - Copy.txt", "b - Copy.txt"]);
        // Undo takes them away again.
        f.click(4, Modifiers::none());
        f.keys("ctrl-x");
        f.settle();
        f.keys("home");
        f.keys("enter");
        f.loaded();
        let target = f.place();
        f.keys("ctrl-v");
        f.until("the cut file is here", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.snapshot.len() == 1 && listing.selection.len() == 1
        });
        let moved = f.selected().remove(0);
        assert!(f.exists(&format!(r"{target}\{moved}")));
        assert!(!f.exists(&format!(r"C:\work\{moved}")));
        assert!(f.has(&moved));
    }

    /// The new file goes to the real disk, and the list is of the one in memory. So that one has the file already.
    #[gpui::test]
    fn a_picture_or_text_becomes_a_file(cx: &mut TestAppContext) {
        let real = tempfile::tempdir().expect("a folder");
        let folder = real.path().to_str().expect("a plain name").to_owned();
        let names = [
            "Pasted picture.png",
            "Pasted text (2).txt",
            "Pasted text.txt",
        ];
        let disk = MemBackend::new();
        for name in names {
            disk.add_file(&at(&format!("{folder}/{name}")), vec![0; 3]);
        }
        let clipboard = bex_platform::MemoryClipboard::default();
        let platform = Services {
            clipboard: Arc::new(clipboard.clone()),
            ..Services::fallback()
        };
        let mut f = Fixture::on(cx, &folder, disk, platform, false);
        let read = |name: &str| std::fs::read(real.path().join(name)).ok();
        let can_paste = |f: &mut Fixture| {
            f.settle();
            f.tab
                .read_with(&f.cx, |tab, cx| tab.can_paste(tab.place(), cx))
        };
        assert!(!can_paste(&mut f));
        f.keys("ctrl-v");
        assert_eq!(names.map(read), [None, None, None]);

        clipboard.set_picture(b"a picture".to_vec());
        assert!(can_paste(&mut f));
        f.keys("ctrl-v");
        f.until("the name is edited", |tab| tab.renaming.is_some());
        assert_eq!(f.selected(), ["Pasted picture.png"]);
        assert_eq!(read(names[0]).as_deref(), Some(&b"a picture"[..]));
        f.keys("escape");

        let text = "\u{5E9}\u{5DC}\u{5D5}\u{5DD}\r\n\u{1F600}";
        bex_platform::Clipboard::set_text(&clipboard, bex_platform::Owner::NONE, text)
            .expect("put");
        for name in [names[2], names[1]] {
            f.keys("ctrl-v");
            f.until("the name is edited", |tab| tab.renaming.is_some());
            assert_eq!(f.selected(), [name]);
            assert_eq!(read(name).as_deref(), Some(text.as_bytes()));
            f.keys("escape");
        }

        // In S3 Paste is for files alone.
        let s3 = bex_core::Location::parse("s3://bucket/").expect("a place");
        f.tab
            .read_with(&f.cx, |tab, cx| assert!(!tab.can_paste(&s3, cx)));
    }

    /// Whether the line about running jobs is drawn again and again.
    fn is_looking(f: &mut Fixture) -> bool {
        f.cx.update(|_, cx| crate::shared::Shared::of(cx).work.read(cx).is_looking())
    }

    /// Copies a file to where there is one of its name.
    fn ask(f: &mut Fixture) -> bex_ops::Job {
        f.click(2, Modifiers::none());
        f.keys("ctrl-c home enter");
        f.loaded();
        f.keys("ctrl-v");
        let engine =
            f.cx.update(|_, cx| crate::shared::Shared::of(cx).services.ops.clone());
        let job = engine.jobs().pop().expect("a job");
        assert_eq!(
            job.wait_for(Duration::from_secs(20)),
            bex_ops::Phase::NeedsAnswer
        );
        job
    }

    /// The question may be there overnight.
    #[gpui::test]
    fn nothing_ticks_while_a_copy_waits_for_an_answer(cx: &mut TestAppContext) {
        let fill = |disk: &MemBackend| {
            small(disk);
            disk.add_file(&at(r"C:\work\sub\a.txt"), vec![1; 10]);
        };
        let mut f = Fixture::new(cx, r"C:\work", fill);
        let job = ask(&mut f);
        assert!(is_looking(&mut f), "for the first moment");
        let mut rests = || {
            for _ in 0..200 {
                f.cx.executor().advance_clock(Duration::from_millis(100));
                f.settle();
                if !is_looking(&mut f) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("the line about the copy is drawn for ever");
        };
        rests();
        // It goes on, and is over.
        job.answer_conflicts(bex_ops::OnConflict::KeepBoth);
        job.wait();
        rests();
    }

    #[gpui::test]
    fn jobs_with_controls_of_their_own_tick_there(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", |disk| {
            small(disk);
            disk.add_file(&at(r"C:\work\sub\a.txt"), vec![1; 10]);
        });
        f.cx.update(|_, cx| crate::set_operations_ui(|_, _, _| {}, cx));
        let job = ask(&mut f);
        assert!(!is_looking(&mut f));
        job.cancel();
    }

    /// Says what Windows says while files are dragged, and gives the tag that Windows would show.
    fn drag(f: &mut Fixture, event: DropEvent) -> String {
        let answer =
            f.cx.update(|window, cx| crate::drops::dragged(event, window, cx));
        f.settle();
        let tag = answer.tag.unwrap_or_default();
        assert_eq!(answer.effect.is_empty(), !tag.text.contains("%1"));
        tag.text.replace("%1", &tag.name)
    }

    #[gpui::test]
    fn files_are_dropped_on_folders(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        let scale = f.cx.update(|window, _| window.scale_factor());
        let state = |at: Point<Pixels>, ctrl| DragState {
            x: f32::from(at.x * scale) as i32,
            y: f32::from(at.y * scale) as i32,
            ctrl,
            ..DragState::default()
        };
        let (sub, zoo, empty) = (f.row(0), f.row(1), f.row(14));
        let enter = |path, at| DropEvent::Enter {
            paths: vec![LocalPath::parse(path).expect("a path")],
            allowed: DropEffects::all(),
            state: state(at, false),
        };
        assert_eq!(drag(&mut f, enter(r"C:\work\a.txt", sub)), "Move to sub");
        assert_eq!(
            drag(&mut f, DropEvent::Over(state(zoo, true))),
            "Copy to Zoo"
        );
        // It is in this folder already: only a copy makes sense.
        assert_eq!(drag(&mut f, DropEvent::Over(state(empty, false))), "");
        assert_eq!(
            drag(&mut f, DropEvent::Over(state(empty, true))),
            "Copy to work"
        );
        drag(&mut f, DropEvent::Leave);
        // Another drive copies, and a folder never goes into itself.
        assert_eq!(drag(&mut f, enter(r"D:\a.txt", empty)), "Copy to work");
        drag(&mut f, DropEvent::Leave);
        assert_eq!(drag(&mut f, enter(r"C:\work\sub", sub)), "Can't move here");
        drag(&mut f, DropEvent::Leave);
        drag(&mut f, enter(r"C:\work\a.txt", sub));
        assert_eq!(
            drag(&mut f, DropEvent::Drop(state(sub, false))),
            "Move to sub"
        );
        f.until("the file has left the list", |tab| {
            let listing = tab.listing.as_ref().expect("a folder");
            listing.snapshot.len() == 11
        });
        assert!(f.exists(r"C:\work\sub\a.txt") && !f.exists(r"C:\work\a.txt"));
    }

    /// A terminal types the paths. Nothing happens to the files.
    #[gpui::test]
    fn dropped_paths_are_taken_by_who_wants_them(cx: &mut TestAppContext) {
        struct Prompt(Rc<RefCell<Vec<String>>>);
        impl Render for Prompt {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let typed = self.0.clone();
                let prompt = div().id("prompt").w(px(100.)).h(px(50.));
                take_dropped_paths(prompt, "Paste path", move |paths, _, _| {
                    let paths = paths.iter().map(|path| path.display().to_string());
                    typed.borrow_mut().extend(paths);
                })
            }
        }

        let mut f = Fixture::new(cx, r"C:\work", small);
        let typed = Rc::new(RefCell::new(Vec::new()));
        let prompt = Prompt(typed.clone());
        let window = f.cx.add_window(|_, _| prompt).into();
        f.settle();
        let scale =
            f.cx.update_window(window, |_, window, _| window.scale_factor())
                .expect("a window");
        let state = |x: f32| DragState {
            x: (x * scale) as i32,
            y: (10. * scale) as i32,
            ..DragState::default()
        };
        let mut drag = |event: DropEvent| {
            let answer = f.cx.update_window(window, |_, window, cx| {
                crate::drops::dragged(event, window, cx)
            });
            answer.expect("a window")
        };
        let enter = |allowed| DropEvent::Enter {
            paths: vec![LocalPath::parse(r"C:\work\a.txt").expect("a path")],
            allowed,
            state: state(10.),
        };
        let answer = drag(enter(DropEffects::all()));
        assert_eq!(answer, DropAnswer::new(DropEffects::COPY, "Paste path", ""));
        assert_eq!(drag(DropEvent::Over(state(150.))), DropAnswer::NO);
        assert_eq!(drag(DropEvent::Drop(state(150.))), DropAnswer::NO);
        assert!(typed.borrow().is_empty());
        // Who only gives files away can't be told that they stay.
        assert_eq!(drag(enter(DropEffects::MOVE)), DropAnswer::NO);
        drag(DropEvent::Leave);
        drag(enter(DropEffects::all()));
        drag(DropEvent::Drop(state(10.)));
        assert_eq!(*typed.borrow(), [r"C:\work\a.txt"]);
        f.settle();
        assert!(f.exists(r"C:\work\a.txt"));
    }

    #[gpui::test]
    fn the_menu_opens_at_the_item(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", small);
        let row = f.row(3);
        f.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
        f.settle();
        // Selected on the way down, and the menu comes on the way up.
        assert_eq!(f.selected(), ["b.txt"]);
        let open = |f: &mut Fixture| {
            f.cx.update(|window, cx| {
                !bex_workbench::OverlayStack::of(window, cx)
                    .read(cx)
                    .is_empty()
            })
        };
        assert!(!open(&mut f));
        f.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
        f.settle();
        assert!(open(&mut f));
        f.keys("escape");
        assert!(!open(&mut f));
        f.keys("shift-f10");
        assert!(open(&mut f));
    }
}

/// Searching below the open folder.
mod searching {
    use bex_workbench::SearchScope;

    use super::*;

    fn deep(disk: &MemBackend) {
        small(disk);
        disk.add_file(&at(r"C:\work\Chapter 0.md"), vec![0; 10]);
        disk.add_file(&at(r"C:\work\sub\Chapter 1.md"), vec![0; 10]);
        disk.add_file(&at(r"C:\work\sub\deeper\My chapter.md"), vec![0; 10]);
        disk.add_file(&at(r"C:\work\hidden\Chapter 9.md"), vec![0; 10]);
        disk.edit(&at(r"C:\work\hidden"), |entry| entry.attrs = Attrs::HIDDEN);
    }

    impl Fixture {
        fn search(&mut self, query: Option<&str>) {
            let (tab, query) = (self.tab.clone(), query.map(str::to_owned));
            self.cx.update(|window, cx| {
                tab.update(cx, |tab, cx| tab.search(query.as_deref(), window, cx));
            });
            self.until("the search is over", |tab| {
                tab.results.as_ref().is_none_or(|search| {
                    let results = tab.listing.as_ref().expect("results");
                    !search.folder_shows && tab.old.is_none() && results.is_finished()
                })
            });
        }

        fn message(&mut self) -> Option<crate::messages::Message> {
            self.tab.read_with(&self.cx, |tab, cx| {
                let listing = tab.listing.as_ref().expect("a folder");
                crate::messages::message(listing, tab.slow, tab.search.as_deref(), cx)
            })
        }
    }

    #[gpui::test]
    fn finds_what_is_in_subfolders(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", deep);
        f.click(3, Modifiers::none());
        let chosen = f.selected();
        f.search(Some("chapter"));
        assert_eq!(
            f.names(),
            ["Chapter 0.md", "Chapter 1.md", "My chapter.md"],
            "the open folder first, and nothing from hidden folders"
        );
        assert_eq!(f.status(), ["3 results"]);
        assert_eq!(f.place(), r"C:\work");
        let state = f.tab.read_with(&f.cx, |tab, cx| tab.search_state(cx));
        assert_eq!((state.found, state.running), (Some(3), false));
        f.keys("down");
        assert_eq!(f.selected(), ["Chapter 0.md"]);
        f.keys("escape");
        assert_eq!(f.names().len(), 13, "the folder is back");
        assert_eq!(f.selected(), chosen, "with what was selected in it");
        assert!(f.tab.read_with(&f.cx, |tab, _| tab.search.is_none()));
    }

    #[gpui::test]
    fn results_say_which_folder_they_are_in(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", deep);
        assert!(f.cx.debug_bounds("files.header.folder").is_none());
        f.search(Some("chapter"));
        let header = f.cx.debug_bounds("files.header.folder").expect("a header");
        let cell = f.cx.debug_bounds("files.row:2.folder").expect("a cell");
        assert_eq!((cell.left(), cell.right()), (header.left(), header.right()));
        let name = f.cx.debug_bounds("files.row:2.name").expect("a name");
        assert_eq!(name.right(), cell.left(), "right after the name");
        let modified = f.cx.debug_bounds("files.row:2.modified").expect("a date");
        assert_eq!(modified.left(), cell.right());
        let folders = f.tab.read_with(&f.cx, |tab, _| {
            let listing = tab.listing.as_ref().expect("results");
            let rows = listing.snapshot.rows(0..3);
            rows.map(|item| crate::search::folder_text(item.folder, listing.location()).to_string())
                .collect::<Vec<_>>()
        });
        assert_eq!(folders, ["work", r"work\sub", r"work\sub\deeper"]);
        f.cx.simulate_click(header.center(), Modifiers::none());
        f.settle();
        let sort = f.tab.read_with(&f.cx, |tab, _| tab.view().sort);
        assert_eq!(sort.by, bex_core::dir::SortBy::Folder);
        // Widths are those of the results, and the folder has its own columns again afterwards.
        let line = point(header.right(), header.center().y);
        f.cx.simulate_mouse_down(line, MouseButton::Left, Modifiers::none());
        f.settle();
        let to = line - point(px(40.), px(0.));
        f.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        f.settle();
        f.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        f.settle();
        let cell = f.cx.debug_bounds("files.row:2.folder").expect("a cell");
        assert_eq!(cell.size.width, header.size.width - px(40.));
        f.keys("escape");
        assert!(f.cx.debug_bounds("files.header.folder").is_none());
        let view = f.tab.read_with(&f.cx, |tab, _| tab.view());
        assert!(view.columns.is_empty(), "{:?}", view.columns);
    }

    #[gpui::test]
    fn results_can_be_deleted_where_they_are(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", deep);
        f.search(Some("chapter"));
        f.keys("down down down");
        assert_eq!(f.selected(), ["My chapter.md"]);
        f.keys("shift-delete");
        f.keys("shift-tab enter");
        f.until("it is gone", |tab| {
            tab.listing
                .as_ref()
                .is_some_and(|results| results.snapshot.len() == 2)
        });
        assert!(
            f.disk
                .stat(&at(r"C:\work\sub\deeper\My chapter.md"))
                .is_err()
        );
        assert!(f.disk.stat(&at(r"C:\work\sub\Chapter 1.md")).is_ok());
    }

    #[gpui::test]
    fn says_where_it_looked(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", |disk| {
            deep(disk);
            disk.refuse(&at(r"C:\work\Zoo"), Some(ErrorKind::AccessDenied));
        });
        f.search(Some("nowhere"));
        let message = f.message().expect("a message");
        assert_eq!(message.text, "No items match “nowhere”.");
        assert_eq!(
            message.more.as_deref(),
            Some("Subfolders were searched too. One folder couldn't be opened.")
        );
        let tab = f.tab.clone();
        f.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| {
                tab.set_search_scope(SearchScope::ThisFolder, window, cx);
            });
        });
        f.search(Some("My"));
        f.until("the folder is filtered", |tab| {
            let listing = tab.listing.as_ref();
            tab.results.is_none() && listing.is_some_and(|folder| folder.snapshot.is_empty())
        });
        let message = f.message().expect("a message");
        assert_eq!(
            message.more.as_deref(),
            Some("Only this folder was searched.")
        );
        let button =
            f.cx.debug_bounds("files.message.action:0")
                .expect("a button");
        f.cx.simulate_click(button.center(), Modifiers::none());
        f.until("it is found below", |tab| {
            tab.listing
                .as_ref()
                .is_some_and(|results| results.snapshot.len() == 1)
        });
        assert_eq!(f.names(), ["My chapter.md"]);
    }

    #[gpui::test]
    fn a_folder_among_the_results_opens(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work", deep);
        f.search(Some("deeper"));
        assert_eq!(f.names(), ["deeper"]);
        f.keys("down enter");
        f.loaded();
        assert_eq!(f.place(), r"C:\work\sub\deeper");
        assert_eq!(f.names(), ["My chapter.md"]);
        f.navigate(NavigateTo::Back);
        assert_eq!(f.place(), r"C:\work");
        f.until("the results are there again", |tab| {
            let results = tab.ready().filter(|listing| listing.tally.is_some());
            results.is_some_and(|results| results.snapshot.len() == 1)
        });
        f.keys("escape");
        assert_eq!(f.names().len(), 13);
    }
}

/// Places that are gone for a while.
mod missing {
    use super::*;

    #[gpui::test]
    fn a_folder_that_is_back_shows_when_the_tab_does(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, r"C:\work\new", small);
        let failed = |tab: &FilesTab| {
            tab.listing.as_ref().is_some_and(|listing| {
                matches!(
                    listing.snapshot.state(),
                    bex_core::dir::LoadState::Failed(_)
                )
            })
        };
        assert!(f.tab.read_with(&f.cx, |tab, _| failed(tab)));
        let back = |f: &mut Fixture| {
            let tab = f.tab.clone();
            f.cx.update(|window, cx| {
                tab.update(cx, |tab, cx| {
                    tab.set_active(false, window, cx);
                    tab.set_active(true, window, cx);
                });
            });
            f.settle();
        };
        back(&mut f);
        assert!(f.tab.read_with(&f.cx, |tab, _| failed(tab)), "still gone");
        f.disk.add_file(&at(r"C:\work\new\one.txt"), vec![0; 10]);
        back(&mut f);
        f.until("the folder is back", |tab| {
            tab.listing
                .as_ref()
                .is_some_and(|listing| listing.snapshot.len() == 1)
        });
        assert!(f.tab.read_with(&f.cx, |tab, _| tab.sought.is_none()));
    }

    #[test]
    fn the_folder_above_says_when_it_is_back() {
        use bex_core::dir::Notice;
        use bex_platform::WatchEvent;

        let disk = MemBackend::new();
        disk.add_dir(&at(r"C:\work"));
        let above = crate::network::nearest_above(&disk, &at(r"C:\work\new\sub"));
        let (folder, name) = above.expect("a folder that is there");
        assert_eq!(at(r"C:\work"), folder.into());
        assert_eq!(name, Name::from("new"));
        assert!(crate::network::nearest_above(&disk, &at(r"E:\new")).is_none());

        let says = |notice| crate::network::may_have(&WatchEvent::Changed(vec![notice]), &name);
        assert!(says(Notice::Added(Name::from("NEW"))));
        assert!(says(Notice::Rescan));
        assert!(!says(Notice::Added(Name::from("other"))));
        assert!(!says(Notice::Removed(Name::from("new"))));
    }

    #[gpui::test]
    fn a_share_offers_to_sign_in(cx: &mut TestAppContext) {
        let f = Fixture::new(cx, r"\\nas\team", |disk| {
            disk.add_dir(&at(r"\\nas\team"));
            disk.refuse(&at(r"\\nas\team"), Some(ErrorKind::Auth));
        });
        let message = f.tab.read_with(&f.cx, |tab, cx| {
            let listing = tab.listing.as_ref().expect("a folder");
            crate::messages::message(listing, tab.slow, None, cx).expect("a message")
        });
        assert_eq!(message.text, r"\\nas needs a user name and password.");
        assert_eq!(message.answers[0], crate::messages::Answer::SignIn);
    }
}
