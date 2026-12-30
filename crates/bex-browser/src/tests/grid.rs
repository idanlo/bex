//! The icon views.

use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

use bex_platform::{Image, ThumbnailRequest, Thumbnails};
use bex_settings::ViewMode;
use gpui::{ScrollDelta, ScrollEvent};

use super::*;
use crate::shared::Shared;

/// Folders `sub` and `Zoo`, and so many files from `100.txt` on.
fn many(count: usize) -> impl FnOnce(&MemBackend) {
    move |disk| {
        disk.add_dir(&at(r"C:\work\sub"));
        disk.add_dir(&at(r"C:\work\Zoo"));
        for index in 100..100 + count {
            disk.add_file(&at(&format!(r"C:\work\{index}.txt")), vec![0; 10]);
        }
    }
}

impl Fixture {
    fn wheel(&mut self, notches: f32, modifiers: Modifiers) {
        let list = self.listing(|list| list.scroll.0.borrow().base_handle.bounds());
        self.cx.simulate_event(ScrollEvent {
            position: list.center(),
            delta: ScrollDelta::Lines(point(0., notches * 3.)),
            modifiers,
            ..ScrollEvent::default()
        });
        self.settle();
    }

    fn icons(&mut self) -> Option<u32> {
        self.tab.read_with(&self.cx, |tab, _| tab.view().icons())
    }

    fn per_line(&mut self) -> usize {
        self.listing(|list| list.lines.per_line)
    }

    fn cell(&mut self, row: usize) -> gpui::Bounds<Pixels> {
        self.tab
            .read_with(&self.cx, |tab, _| tab.row_bounds(row))
            .expect("the list is there")
    }

    fn drags(&mut self, from: Point<Pixels>, to: Point<Pixels>, modifiers: Modifiers) {
        self.cx
            .simulate_mouse_down(from, MouseButton::Left, modifiers);
        self.settle();
        for part in [0.3, 0.7, 1.] {
            let on_the_way = from + (to - from) * part;
            self.cx
                .simulate_mouse_move(on_the_way, MouseButton::Left, modifiers);
            self.settle();
        }
        self.cx.simulate_mouse_up(to, MouseButton::Left, modifiers);
        self.settle();
    }
}

#[gpui::test]
fn the_wheel_with_ctrl_goes_through_the_sizes(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(300));
    let ctrl = Modifiers::control();
    f.wheel(-1., ctrl);
    assert_eq!(f.icons(), None, "Details is the end");
    f.wheel(1., ctrl);
    assert_eq!(f.icons(), Some(48));
    f.wheel(1., ctrl);
    f.wheel(1., ctrl);
    assert_eq!(f.icons(), Some(80));
    let scrolled = f.top();
    assert_eq!(scrolled, px(0.), "the list doesn't scroll with it");
    // A touchpad.
    for _ in 0..10 {
        f.wheel(-0.1, ctrl);
    }
    assert_eq!(f.icons(), Some(64));
    f.wheel(30., ctrl);
    assert_eq!(f.icons(), Some(256));
    f.wheel(-13., ctrl);
    assert_eq!(f.icons(), Some(48));
    f.wheel(-1., ctrl);
    assert_eq!(f.icons(), None);
    f.wheel(-1., Modifiers::none());
    assert!(f.top() < px(0.), "without Ctrl it scrolls");
}

#[gpui::test]
fn the_grid_draws_only_what_is_in_sight(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(300));
    f.keys("ctrl-shift-2");
    assert_eq!(f.icons(), Some(96));
    let per_line = f.per_line();
    assert!(per_line > 3, "{per_line}");
    for row in [0, 1, per_line] {
        let cell = f.cell(row);
        let id: &'static str = format!("files.row:{row}").leak();
        assert_eq!(f.cx.debug_bounds(id), Some(cell), "{row}");
        assert_eq!(cell.size, size(px(112.), px(148.)));
    }
    assert_eq!(f.cx.debug_bounds("files.row:250"), None);
    assert_eq!(f.cx.debug_bounds("files.header"), None);
    f.keys("ctrl-shift-6");
    assert_eq!(f.per_line(), 1);
    assert!(f.cx.debug_bounds("files.header").is_some());
}

#[gpui::test]
fn arrows_go_four_ways(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(300));
    f.keys("ctrl-shift-3");
    let names = f.names();
    let per_line = f.per_line();
    let mut goes = |keys: &str, row: usize| {
        f.keys(keys);
        assert_eq!(f.selected(), [names[row].clone()], "{keys}");
        assert!(f.is_visible(row), "{keys}");
    };
    let last = names.len() - 1;
    let last_line = last / per_line;
    goes("right", 0); // the first key only selects
    goes("right", 1);
    goes("down", per_line + 1);
    goes("left", per_line);
    goes("left", per_line - 1);
    goes("up", per_line - 1);
    goes("down", 2 * per_line - 1);
    goes("end", last);
    goes("down", last);
    goes("right", last);
    goes("up", last - per_line);
    goes("home", 0);
    goes("left", 0);
    for _ in 0..last_line {
        f.keys("pagedown");
    }
    assert_eq!(f.selected(), [names[last].clone()]);
    for _ in 0..last_line {
        f.keys("pageup");
    }
    assert_eq!(f.selected(), [names[0].clone()]);
    f.keys("pagedown");
    let row = names.iter().position(|name| *name == f.focused());
    assert_eq!(row.map(|row| row % per_line), Some(0), "in the same column");
    f.keys("home");
    f.keys("shift-down");
    assert_eq!(f.selected().len(), per_line + 1);
    // Nothing is below the last cells of the line before the last, so it goes to the last item.
    if !names.len().is_multiple_of(per_line) {
        let row = last_line * per_line - 1;
        f.click(0, Modifiers::none());
        f.keys("end");
        f.keys("home");
        f.tab.update(&mut f.cx, |tab, cx| {
            tab.change_selection(cx, |selection, snapshot| selection.select(snapshot, row));
        });
        f.keys("down");
        assert_eq!(f.selected(), [names[last].clone()]);
    }
}

#[gpui::test]
fn a_rectangle_selects_cells(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(20));
    f.keys("ctrl-shift-2");
    let names = f.names();
    let per_line = f.per_line();
    let right = f.cell(per_line - 1).right() + px(10.);
    // From the empty strip at the right into the last cell but one of the first two lines.
    let to = f.cell(2 * per_line - 2).center();
    let from = point(right, f.cell(0).top() + px(5.));
    f.drags(from, to, Modifiers::none());
    let of = |rows: &[usize]| -> Vec<String> { rows.iter().map(|&r| names[r].clone()).collect() };
    let expected = [
        per_line - 2,
        per_line - 1,
        2 * per_line - 2,
        2 * per_line - 1,
    ];
    assert_eq!(f.selected(), of(&expected));
    assert_eq!(
        f.focused(),
        names[2 * per_line - 2],
        "the one at the pointer"
    );
    // With Ctrl it turns them around.
    let ctrl = Modifiers::control();
    let to = f.cell(per_line - 1).center();
    f.drags(from, to, ctrl);
    assert_eq!(
        f.selected(),
        of(&[per_line - 2, 2 * per_line - 2, 2 * per_line - 1])
    );
    // A click between two cells is one on the folder.
    let cell = f.cell(0);
    let between = point(cell.right() + px(2.), cell.center().y);
    f.cx.simulate_click(between, Modifiers::none());
    f.settle();
    assert!(f.selected().is_empty());
    f.click(3, Modifiers::none());
    f.click(1, Modifiers::shift());
    assert_eq!(f.selected(), of(&[1, 2, 3]));
}

#[gpui::test]
fn the_view_is_kept_for_the_folder(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(300));
    f.keys("ctrl-shift-1");
    f.wheel(-2., Modifiers::control());
    assert_eq!(f.icons(), Some(224));
    f.goes(r"C:\work\sub");
    assert_eq!(f.icons(), None, "only of this folder");
    f.back();
    assert_eq!(f.icons(), Some(224));
    assert!(f.per_line() > 1);
}

#[gpui::test]
fn the_same_items_stay_in_sight(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(900));
    f.keys("ctrl-shift-2");
    let handle = f.listing(|list| list.scroll.0.borrow().base_handle.clone());
    let line = f.listing(|list| list.lines.height);
    handle.set_offset(point(px(0.), -line * 20.));
    f.settle();
    let first = 20 * f.per_line();
    let sees = |f: &mut Fixture, what: &str| {
        let list = handle.bounds();
        let cell = f.cell(first);
        let height = f.listing(|list| list.lines.height);
        assert!(
            cell.top() > list.top() - height && cell.top() < list.top() + height,
            "{what}: {cell:?} in {list:?}"
        );
    };
    let ctrl = Modifiers::control();
    // Up and down again, more than once: it doesn't creep away.
    for _ in 0..4 {
        for notches in [1., 1., 1., -2., -4., 3.] {
            f.wheel(notches, ctrl);
            sees(&mut f, "the wheel");
        }
    }
    f.cx.simulate_resize(size(px(700.), px(800.)));
    f.settle();
    sees(&mut f, "a narrow window");
    f.keys("ctrl-shift-6");
    sees(&mut f, "Details");
    f.keys("ctrl-shift-3");
    sees(&mut f, "icons");
    // Files that come above it push it on, and the list goes with it.
    for index in 0..f.per_line() {
        f.disk
            .add_file(&at(&format!(r"C:\work\0{index:03}.txt")), vec![]);
        f.act_refresh();
        f.loaded();
    }
    let moved = f.per_line();
    let list = handle.bounds();
    let cell = f.cell(first + moved);
    assert!(
        (cell.top() - list.top()).abs() < cell.size.height * 1.5,
        "{cell:?} in {list:?}"
    );
}

#[gpui::test]
fn the_focused_item_stays_in_sight(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(300));
    f.keys("ctrl-shift-3");
    let row = f.per_line() * 5 + 3;
    f.click(row, Modifiers::none());
    for _ in 0..13 {
        f.wheel(1., Modifiers::control());
        assert!(f.is_visible(row), "{:?}", f.icons());
    }
}

#[gpui::test]
fn a_new_name_is_typed_below_the_picture(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(30));
    f.keys("ctrl-shift-3");
    f.click(3, Modifiers::none());
    f.keys("f2");
    let field = f.cx.debug_bounds("files.rename").expect("the field");
    let cell = f.cell(3);
    assert!(field.top() > cell.top() + px(48.) && field.bottom() <= cell.bottom());
    assert!(
        (field.center().x - cell.center().x).abs() < px(2.),
        "{field:?} on {cell:?}"
    );
    f.cx.simulate_input("other");
    f.keys("enter");
    f.until("the new name", |tab| {
        let listing = tab.listing.as_ref().expect("a folder");
        listing
            .snapshot
            .find(Name::from("other.txt").as_ref())
            .is_some()
    });
    // At the edges of the list the field is inside of it.
    f.keys("home");
    f.keys("f2");
    let field = f.cx.debug_bounds("files.rename").expect("the field");
    let list = f.listing(|list| list.scroll.0.borrow().base_handle.bounds());
    assert!(field.left() >= list.left(), "{field:?}");
}

#[gpui::test]
fn the_menu_has_the_views_there_are(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, r"C:\work", many(3));
    let workbench = f.workbench.clone();
    let ids: Vec<String> = f.cx.update(|window, cx| {
        let scope = workbench.read(cx).command_scope(window, cx);
        let entries = crate::commands::view_menu(&scope, cx).into_iter();
        let ids = entries.filter_map(|entry| match entry {
            MenuEntry::Item(item) => Some(item.id().to_string()),
            _ => None,
        });
        ids.collect()
    });
    let views = ["extralargeicons", "largeicons", "mediumicons", "details"];
    assert_eq!(ids[..4], views);
    assert_eq!(ids[4..7], ["group", "extensions", "hiddenitems"]);
    let marked = |f: &Fixture| f.tab.read_with(&f.cx, |tab, _| tab.view().menu_mode());
    assert_eq!(marked(&f), ViewMode::Details);
    f.keys("ctrl-shift-1");
    assert_eq!(marked(&f), ViewMode::ExtraLargeIcons);
    f.wheel(-1., Modifiers::control());
    assert_eq!(marked(&f), ViewMode::LargeIcons);
    f.keys("ctrl-shift-3");
    assert_eq!(marked(&f), ViewMode::MediumIcons);
}

/// Answers when it is told to, and remembers what it was asked for.
#[derive(Clone, Default)]
struct Thumbs {
    asked: Arc<Mutex<Vec<Asked>>>,
    /// So many requests that there ever were.
    count: Arc<AtomicUsize>,
}

type Asked = (ThumbnailRequest, bex_platform::Reply<Image>);

impl Thumbnails for Thumbs {
    fn thumbnail(&self, request: ThumbnailRequest, reply: bex_platform::Reply<Image>) {
        self.count.fetch_add(1, Relaxed);
        self.asked.lock().unwrap().push((request, reply));
    }
}

impl Thumbs {
    fn services(&self) -> Services {
        Services {
            thumbnails: Arc::new(self.clone()),
            ..Services::fallback()
        }
    }

    /// Those that still wait and were not taken back, the newest last, as the names of the files.
    fn waiting(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        let live = asked.iter().filter(|(ask, _)| !ask.cancel.is_cancelled());
        live.map(|(ask, _)| ask.path.file_name().unwrap().display().into_owned())
            .collect()
    }

    /// Answers all of them as Windows would, the newest first.
    fn answer(&self, f: &mut Fixture, has: impl Fn(&str) -> bool) {
        let all = std::mem::take(&mut *self.asked.lock().unwrap());
        for (ask, reply) in all.into_iter().rev() {
            let name = ask.path.file_name().unwrap().display().into_owned();
            reply(match ask.cancel.check() {
                Err(cancelled) => Err(cancelled),
                Ok(()) if !has(&name) => Err(bex_core::error::Error::unsupported()),
                Ok(()) => Ok(Image {
                    width: ask.size,
                    height: ask.size,
                    pixels: vec![200; (ask.size * ask.size * 4) as usize],
                }),
            });
        }
        f.settle();
    }
}

fn kept_bytes(f: &mut Fixture) -> usize {
    f.cx.update(|_, cx| Shared::of(cx).pictures.read(cx).bytes())
}

fn pictures(count: usize) -> MemBackend {
    let disk = MemBackend::new();
    for index in 1000..1000 + count {
        disk.add_file(&at(&format!(r"C:\work\{index}.jpg")), vec![0; 10]);
    }
    disk
}

#[gpui::test]
fn only_cells_in_sight_ask_for_thumbnails(cx: &mut TestAppContext) {
    let thumbs = Thumbs::default();
    let mut f = Fixture::on(cx, r"C:\work", pictures(1000), thumbs.services(), false);
    assert_eq!(thumbs.count.load(Relaxed), 0, "Details has none");
    f.keys("ctrl-shift-2");
    let first = thumbs.waiting();
    let screen = first.len();
    assert!(screen > f.per_line() && screen < 100, "{screen}");
    assert_eq!(
        first.last().map(String::as_str),
        Some("1000.jpg"),
        "the top comes first"
    );
    f.keys("end");
    let last = thumbs.waiting();
    assert!(last.contains(&"1999.jpg".to_owned()), "{last:?}");
    assert!(!last.contains(&"1000.jpg".to_owned()), "taken back");
    f.keys("home");
    thumbs.answer(&mut f, |_| true);
    let side = 96 * f.cx.update(|window, _| window.scale_factor()) as usize;
    assert_eq!(kept_bytes(&mut f), screen * side * side * 4);
    let asked = thumbs.count.load(Relaxed);
    f.keys("down");
    f.keys("ctrl-shift-6");
    f.keys("ctrl-shift-2");
    assert_eq!(thumbs.count.load(Relaxed), asked, "they are here already");
    f.wheel(1., Modifiers::control());
    assert!(thumbs.count.load(Relaxed) > asked, "in the new size");
    let shown =
        f.cx.update(|_, cx| Shared::of(cx).pictures.read(cx).drawn());
    assert!(shown > 0, "the old ones stand in until then");
    // Nobody looks at icons any more.
    f.keys("ctrl-shift-6");
    assert!(thumbs.waiting().is_empty());
    assert!(kept_bytes(&mut f) > 0);
    f.cx.executor().advance_clock(Duration::from_secs(31));
    f.settle();
    assert_eq!(kept_bytes(&mut f), 0);
}

#[gpui::test]
fn thumbnails_never_take_more_than_their_limit(cx: &mut TestAppContext) {
    let thumbs = Thumbs::default();
    let mut f = Fixture::on(cx, r"C:\work", pictures(600), thumbs.services(), false);
    f.keys("ctrl-shift-1");
    let mut most = 0;
    for _ in 0..200 {
        thumbs.answer(&mut f, |_| true);
        most = most.max(kept_bytes(&mut f));
        f.keys("pagedown");
    }
    assert_eq!(f.focused(), "1599.jpg");
    assert!(most <= crate::pictures::MOST_BYTES, "{most}");
    assert!(most > crate::pictures::MOST_BYTES * 9 / 10, "{most}");
}

#[gpui::test]
fn types_without_thumbnails_are_left_alone(cx: &mut TestAppContext) {
    let thumbs = Thumbs::default();
    let disk = pictures(20);
    for index in 0..900 {
        disk.add_file(&at(&format!(r"C:\work\a{index:03}.log")), vec![0; 10]);
    }
    disk.add_file(&at(r"C:\work\a.empty.jpg"), vec![]);
    let mut f = Fixture::on(cx, r"C:\work", disk, thumbs.services(), false);
    f.keys("ctrl-shift-3");
    thumbs.answer(&mut f, |name| name.ends_with("jpg"));
    let asked = thumbs.count.load(Relaxed);
    assert!(asked > 20, "{asked}");
    for _ in 0..5 {
        f.keys("pagedown");
    }
    assert_eq!(thumbs.count.load(Relaxed), asked);
    let waiting = thumbs.waiting();
    assert!(!waiting.contains(&"a.empty.jpg".to_owned()), "{waiting:?}");
}

#[gpui::test]
fn a_server_is_asked_after_a_moment(cx: &mut TestAppContext) {
    let thumbs = Thumbs::default();
    let disk = MemBackend::new();
    for index in 100..700 {
        disk.add_file(&at(&format!(r"\\srv\share\work\{index}.jpg")), vec![0; 10]);
    }
    let place = r"\\srv\share\work";
    let mut f = Fixture::on(cx, place, disk, thumbs.services(), false);
    f.keys("ctrl-shift-2");
    f.keys("pagedown"); // to the last item in sight, so nothing moves yet
    for _ in 0..5 {
        f.cx.executor().advance_clock(Duration::from_millis(100));
        f.keys("pagedown");
    }
    assert_eq!(thumbs.count.load(Relaxed), 0, "nothing stayed in sight");
    f.cx.executor().advance_clock(Duration::from_millis(250));
    f.settle();
    let waiting = thumbs.waiting();
    assert!(!waiting.is_empty());
    assert!(!waiting.contains(&"100.jpg".to_owned()), "{waiting:?}");
}

#[gpui::test]
fn another_tab_in_front_takes_the_requests_back(cx: &mut TestAppContext) {
    let thumbs = Thumbs::default();
    let mut f = Fixture::on(cx, r"C:\work", pictures(300), thumbs.services(), false);
    f.keys("ctrl-shift-2");
    assert!(!thumbs.waiting().is_empty());
    let tab = f.tab.clone();
    f.cx.update(|window, cx| tab.update(cx, |tab, cx| tab.set_active(false, window, cx)));
    f.cx.update(|_, _| {});
    assert!(thumbs.waiting().is_empty());
}
