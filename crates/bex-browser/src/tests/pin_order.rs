//! The order that a person gives the pinned folders, with the mouse and with the menu, and folders that are dropped there.

use bex_core::{Location, path::LocalPath};
use bex_platform::{DragState, DropAnswer, DropEffects, DropEvent, OutsidePin, PinSource};
use gpui::AppContext as _;

use super::{
    pins::{in_group, pin, say, some_pins},
    places::Drives,
    *,
};
use crate::{
    pins::{self, with_moved, with_new},
    shared::Shared,
};

/// `"abC"`: folders called a, b and C.
fn folders(names: &str) -> Vec<Location> {
    let folder = |name| at(&format!(r"\\srv\share\{name}"));
    names.chars().map(folder).collect()
}

fn names(places: &[Location]) -> String {
    places.iter().map(Location::title).collect()
}

#[test]
fn new_rows_find_a_place_by_themselves() {
    /// Explorer's, Bex's own and Clover's rows.
    fn new(order: &str, explorer: &str, own: &str, clover: &str) -> String {
        let part = |names, of| folders(names).into_iter().map(move |at| (at, of));
        let rows: Vec<_> = part(explorer, Some(PinSource::Explorer))
            .chain(part(own, None))
            .chain(part(clover, Some(PinSource::Clover)))
            .collect();
        names(&with_new(&folders(order), &rows))
    }
    assert_eq!(new("cab", "abc", "", ""), "cab", "nothing is new");
    assert_eq!(new("cab", "cba", "", ""), "cab", "Explorer sorts its own");
    assert_eq!(new("cab", "abcn", "", ""), "cnab", "behind the one before");
    assert_eq!(new("cab", "anmbc", "", ""), "canmb", "two, in their order");
    assert_eq!(new("cab", "nabc", "", ""), "cabn", "the first of its list");
    assert_eq!(new("cab", "ab", "cn", ""), "cnab", "Bex's own");
    assert_eq!(new("cab", "ab", "n", "c"), "cabn", "each list for itself");
    assert_eq!(new("cab", "ab", "", "cxy"), "cxyab");
    // What isn't pinned now keeps its place, and nothing depends on it.
    assert_eq!(new("caxb", "abcn", "", ""), "cnaxb");
    assert_eq!(new("cabx", "ncab", "", ""), "cabnx");
    assert_eq!(new("aAb", "Ab", "", ""), "ab", "each folder once");
}

#[test]
fn rows_move_before_one_that_stays() {
    fn moved(order: &str, shown: &str, moved: &str, before: &str) -> String {
        let before = folders(before);
        let order = with_moved(
            &folders(order),
            &folders(shown),
            &folders(moved),
            before.first(),
        );
        names(&order)
    }
    assert_eq!(moved("abcd", "abcd", "d", "a"), "dabc");
    assert_eq!(moved("abcd", "abcd", "a", ""), "bcda");
    assert_eq!(moved("abcd", "abcd", "b", "c"), "abcd");
    assert_eq!(moved("abcd", "abcd", "b", "b"), "abcd");
    assert_eq!(
        moved("abcd", "abcd", "ca", "a"),
        "cabd",
        "beside themselves"
    );
    assert_eq!(moved("abcd", "abcd", "xy", "b"), "axybcd", "new ones");
    // Behind the last one that shows, not behind those that are gone.
    assert_eq!(moved("agbx", "ab", "a", ""), "gbax");
    // Folders that are gone are not remembered for ever.
    let many: Vec<Location> = (0..150).map(|i| at(&format!(r"\\srv\old\{i}"))).collect();
    let order = [many, folders("ab")].concat();
    let left = with_moved(&order, &folders("ab"), &folders("b"), folders("a").first());
    assert_eq!(left.len(), 102);
    assert_eq!(names(&left[100..]), "ba");
}

fn explorer(drives: &Drives, pins: &[&str]) {
    let pins = pins.iter().map(|at| pin(at, None, None)).collect();
    say(drives, PinSource::Explorer, Ok(pins));
}

impl Fixture {
    /// The pinned folders by their last names.
    fn order(&mut self) -> String {
        self.cx.update(|_, cx| {
            let pins = Shared::of(cx).places.read(cx).pinned().iter();
            let names: Vec<_> = pins.map(|pin| pin.location.title()).collect();
            names.join(" ")
        })
    }

    fn put(&mut self, folder: &str, before: Option<&str>) {
        let before = before.map(at);
        self.cx
            .update(|_, cx| pins::place(&[at(folder)], before.as_ref(), cx));
        self.settle();
    }

    fn at_row(&mut self, id: &'static str, part: f32) -> Point<Pixels> {
        let bounds = self.cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
        point(bounds.center().x, bounds.top() + bounds.size.height * part)
    }

    fn move_to(&mut self, to: Point<Pixels>, pressed: bool) {
        let button = pressed.then_some(MouseButton::Left);
        self.cx.simulate_mouse_move(to, button, Modifiers::none());
        self.settle();
    }

    fn down(&mut self, at: Point<Pixels>) {
        let (left, none) = (MouseButton::Left, Modifiers::none());
        self.cx.simulate_mouse_down(at, left, none);
        self.settle();
    }

    fn up(&mut self, at: Point<Pixels>) {
        let (left, none) = (MouseButton::Left, Modifiers::none());
        self.cx.simulate_mouse_up(at, left, none);
        self.settle();
    }

    fn saved_order(&mut self) -> usize {
        self.cx.update(|_, cx| AppState::get(cx).pin_order.len())
    }
}

#[gpui::test]
fn changes_elsewhere_leave_the_order_alone(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    say(&drives, PinSource::Clover, Ok(vec![]));
    let (work, team, plans) = (r"C:\work", r"N:\team", r"C:\work\plans");
    explorer(&drives, &[team, work, plans]);
    f.look();
    assert_eq!(f.order(), "team work plans");
    // Without the person's own order everything is as Explorer has it, and nothing is remembered.
    f.put(work, Some(plans));
    assert_eq!(f.saved_order(), 0);

    f.put(plans, Some(team));
    assert_eq!(f.order(), "plans team work");
    explorer(&drives, &[work, plans, team]);
    f.look();
    assert_eq!(f.order(), "plans team work", "sorted in Explorer");
    explorer(&drives, &[work, plans, r"N:\new", team]);
    f.look();
    assert_eq!(f.order(), "plans new team work");
    // It keeps that place without the one it came behind.
    explorer(&drives, &[work, r"N:\new", team]);
    f.look();
    assert_eq!(f.order(), "new team work");
    f.set_pinned(r"N:\mine", true);
    assert_eq!(f.order(), "new team work mine");
    f.set_pinned(r"N:\team", false);
    assert_eq!(f.order(), "new work mine");
    f.set_pinned(r"N:\team", true);
    explorer(&drives, &[plans, work, r"N:\new", team]);
    f.look();
    assert_eq!(f.order(), "plans new team work mine", "back where it was");

    // The switch in Settings takes Explorer's away, and brings them back.
    let switch = |f: &mut Fixture, on| {
        f.cx.update(|_, cx| AppSettings::update(cx, |settings| settings.explorer_pins = on));
        f.look();
    };
    switch(&mut f, false);
    assert_eq!(f.order(), "team work mine");
    switch(&mut f, true);
    assert_eq!(f.order(), "plans new team work mine");

    // The next process has it from its start.
    let next = f.cx.update(|_, cx| {
        let shared = Shared::of(cx);
        let (services, icons) = (shared.services.clone(), shared.icons.clone());
        cx.new(|cx| crate::places::Places::new(&services, icons, None, cx))
    });
    let mut order = String::new();
    for _ in 0..1000 {
        f.settle();
        order = next.read_with(&f.cx, |places, _| {
            let pins = places.pinned().iter();
            let names: Vec<_> = pins.map(|pin| pin.location.title()).collect();
            names.join(" ")
        });
        if !order.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(order, "plans new team work mine");

    let is_rearranged = |f: &mut Fixture| {
        f.cx.update(|_, cx| Shared::of(cx).places.read(cx).is_rearranged())
    };
    assert!(is_rearranged(&mut f));
    f.cx.update(|_, cx| {
        let places = Shared::of(cx).places.clone();
        places.update(cx, |places, cx| places.forget_order(cx));
    });
    f.settle();
    assert_eq!(f.order(), "plans work new team mine");
    assert!(!is_rearranged(&mut f));
}

#[gpui::test]
fn the_rows_of_clover_stay_below(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    explorer(&drives, &[r"N:\team", r"C:\work"]);
    let far = |name: &str, group: Option<(&str, usize)>| OutsidePin {
        group: group.map(|(name, place)| in_group(name, place)),
        ..pin(&format!(r"\\files03\{name}"), None, None)
    };
    let bookmarks = vec![
        far("zulu", None),
        far("acme", Some(("Customers", 1))),
        far("lima", None),
        far("echo", Some(("Archive", 2))),
    ];
    say(&drives, PinSource::Clover, Ok(bookmarks));
    f.look();
    assert_eq!(f.order(), "team work zulu acme lima echo");
    f.put(r"\\files03\lima", Some(r"N:\team"));
    assert_eq!(f.order(), "lima team work zulu acme echo");
    // One from a bookmark folder that is dropped among the rows becomes Bex's own.
    f.put(r"\\files03\echo", Some(r"C:\work"));
    assert_eq!(f.order(), "lima team echo work zulu acme");
    assert!(f.shows("nav.pinned:echo"));
    // So many loose ones have a row of their own, and keep their places for when they are fewer again.
    let many = (0..11).map(|i| far(&format!("s{i}"), None));
    let many = [far("lima", None)].into_iter().chain(many).collect();
    say(&drives, PinSource::Clover, Ok(many));
    f.look();
    assert!(f.order().starts_with("team echo work lima s0 s1"));
    say(&drives, PinSource::Clover, Ok(vec![far("lima", None)]));
    f.look();
    assert_eq!(f.order(), "lima team echo work");
}

#[gpui::test]
fn a_row_is_dragged_to_another_place(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    assert_eq!(f.order(), "work team plans old team acme");
    let place = f.place();
    let (from, to) = (
        f.at_row("nav.pinned:plans", 0.5),
        f.at_row("nav.pinned:work", 0.2),
    );
    f.down(from);
    f.move_to(point(from.x, from.y - px(2.)), true);
    assert!(!f.shows("nav.line"), "not far enough");
    f.move_to(to, true);
    assert!(f.shows("nav.line") && f.shows("nav.lifted"));
    let line = f.cx.debug_bounds("nav.line").expect("a line");
    let first = f.cx.debug_bounds("nav.pinned:work").expect("a row");
    assert_eq!(line.center().y, first.top());
    assert_eq!(f.saved_order(), 0, "only once it is let go");
    f.up(to);
    assert_eq!(f.order(), "plans work team old team acme");
    assert!(!f.shows("nav.line") && !f.shows("nav.lifted"));
    assert!(f.cx.debug_bounds("nav.pinned:plans").expect("it").top() == first.top());

    // Esc, and letting go beside the section, change nothing. Neither is a click, also on the row itself.
    let from = f.at_row("nav.pinned:plans", 0.5);
    let last = f.at_row("nav.pinned:old", 0.9);
    f.down(from);
    f.move_to(last, true);
    assert!(f.shows("nav.line"));
    f.keys("escape");
    assert!(!f.shows("nav.line"));
    f.move_to(from, true);
    f.up(from);
    f.down(from);
    f.move_to(last, true);
    let beside = point(px(700.), last.y);
    f.move_to(beside, true);
    assert!(!f.shows("nav.line"));
    f.up(beside);
    f.down(from);
    f.move_to(last, true);
    f.move_to(from, true);
    f.up(from);
    // The button came up where Bex didn't hear it.
    f.down(from);
    f.move_to(last, true);
    f.move_to(last, false);
    assert!(!f.shows("nav.line"));
    assert_eq!(f.order(), "plans work team old team acme");
    assert_eq!(f.place(), place);

    // The Recycle Bin is above the section: nothing gets there, or between it and the header.
    let from = f.at_row("nav.pinned:team", 0.5);
    let bin = f.at_row("nav.recyclebin", 0.9);
    f.down(from);
    f.move_to(bin, true);
    let line = f.cx.debug_bounds("nav.line").expect("a line");
    let first = f.cx.debug_bounds("nav.pinned:plans").expect("a row");
    assert_eq!(line.center().y, first.top());
    f.keys("escape");
    f.up(bin);
    let from = f.at_row("nav.recyclebin", 0.5);
    f.down(from);
    f.move_to(last, true);
    assert!(!f.shows("nav.line") && !f.shows("nav.lifted"));
    f.up(last);
    assert_eq!(f.order(), "plans work team old team acme");
    assert_eq!(f.place(), place);

    // A click is still one.
    f.press("nav.pinned:plans", MouseButton::Left);
    f.loaded();
    assert_eq!(f.place(), r"C:\work\plans");
}

#[gpui::test]
fn the_pane_scrolls_while_a_row_is_held_at_its_edge(cx: &mut TestAppContext) {
    let (mut f, drives) = some_pins(cx);
    say(&drives, PinSource::Clover, Ok(vec![]));
    let many: Vec<String> = (0..60).map(|i| format!(r"N:\p{i}")).collect();
    explorer(
        &drives,
        &many.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    f.look();
    let from = f.at_row("nav.pinned:p0", 0.5);
    let pane = f.cx.debug_bounds("nav").expect("the pane");
    f.down(from);
    // It scrolls by itself, and comes to rest where the section ends.
    f.move_to(point(from.x, pane.bottom() - px(4.)), true);
    f.up(point(from.x, pane.bottom() - px(4.)));
    assert!(
        f.order().ends_with("p59 work p0") || f.order().ends_with("p59 p0 work"),
        "{}",
        f.order()
    );
}

#[gpui::test]
fn without_animations_only_the_line_moves(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    f.cx.update(|_, cx| cx.set_reduce_motion(true));
    let (from, to) = (
        f.at_row("nav.pinned:plans", 0.5),
        f.at_row("nav.pinned:work", 0.2),
    );
    f.down(from);
    f.move_to(to, true);
    assert!(f.shows("nav.line") && !f.shows("nav.lifted"));
    f.up(to);
    assert!(f.order().starts_with("plans work"));
}

#[gpui::test]
fn the_menu_and_the_keyboard_move_rows(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    let choose = |f: &mut Fixture, row, item| {
        f.press(row, MouseButton::Right);
        assert!(f.shows(item));
        f.press(item, MouseButton::Left);
    };
    choose(&mut f, "nav.pinned:team", "menu.moveup");
    assert_eq!(f.order(), "team work plans old team acme");
    choose(&mut f, "nav.pinned:team", "menu.moveup");
    assert_eq!(f.order(), "team work plans old team acme", "it is greyed");
    f.keys("escape");
    choose(&mut f, "nav.pinned:work", "menu.movedown");
    assert_eq!(f.order(), "team plans work old team acme");
    f.press("nav.pinned.group:Customers", MouseButton::Left);
    f.press("nav.pinned:Acme", MouseButton::Right);
    assert!(f.shows("menu.unpin") && !f.shows("menu.moveup"));
    f.keys("escape");

    // The keyboard goes with the row.
    f.press("nav.pinned:plans", MouseButton::Left);
    f.keys("shift-f6 home down down down down alt-shift-up alt-shift-up");
    assert_eq!(f.order(), "plans team work old team acme");
    f.keys("alt-shift-down");
    assert_eq!(f.order(), "team plans work old team acme");
}

impl Fixture {
    /// What Windows hears about a drag at this place, once the disk has been asked.
    fn over(&mut self, to: Point<Pixels>) -> DropAnswer {
        for _ in 0..10 {
            self.rests(to);
            std::thread::sleep(Duration::from_millis(2));
        }
        self.rests(to)
    }

    fn rests(&mut self, to: Point<Pixels>) -> DropAnswer {
        let state = self.state(to);
        self.tell(DropEvent::Over(state))
    }

    fn drops(&mut self, to: Point<Pixels>) {
        let state = self.state(to);
        self.tell(DropEvent::Drop(state));
    }

    fn state(&mut self, at: Point<Pixels>) -> DragState {
        let scale = self.cx.update(|window, _| window.scale_factor());
        DragState {
            x: f32::from(at.x * scale) as i32,
            y: f32::from(at.y * scale) as i32,
            ..DragState::default()
        }
    }

    fn tell(&mut self, event: DropEvent) -> DropAnswer {
        let answer = self
            .cx
            .update(|window, cx| crate::drops::dragged(event, window, cx));
        self.settle();
        answer
    }

    fn enter(&mut self, paths: &[&str], to: Point<Pixels>) {
        let paths = paths
            .iter()
            .map(|path| LocalPath::parse(path).expect("a path"));
        let event = DropEvent::Enter {
            paths: paths.collect(),
            allowed: DropEffects::all(),
            state: self.state(to),
        };
        self.tell(event);
    }
}

fn text(answer: &DropAnswer) -> String {
    let tag = answer.tag.clone().unwrap_or_default();
    tag.text.replace("%1", &tag.name)
}

#[gpui::test]
fn folders_dropped_between_rows_are_pinned(cx: &mut TestAppContext) {
    let (mut f, _drives) = some_pins(cx);
    for folder in [r"C:\work\one", r"C:\work\two"] {
        f.disk.add_dir(&at(folder));
    }
    let middle = f.at_row("nav.pinned:plans", 0.5);
    let edge = f.at_row("nav.pinned:plans", 0.1);
    let above = f.at_row("nav.pinned:team", 0.9);

    // On the row itself it is moved or copied into that folder.
    f.enter(&[r"C:\work\one"], middle);
    assert_eq!(text(&f.over(middle)), "Move to plans");
    assert!(!f.shows("nav.line"));
    for between in [edge, above] {
        let answer = f.over(between);
        assert_eq!(
            (text(&answer).as_str(), answer.effect),
            ("Pin one", DropEffects::LINK)
        );
        assert!(f.shows("nav.line"));
    }
    f.over(middle);
    assert!(!f.shows("nav.line"));
    f.over(edge);
    f.tell(DropEvent::Leave);
    assert!(!f.shows("nav.line"));
    assert!(f.order().starts_with("work team plans old"));

    f.enter(&[r"C:\work\one"], edge);
    f.over(edge);
    f.drops(edge);
    assert!(!f.shows("nav.line"));
    assert!(f.order().starts_with("work team one plans old"));
    assert!(
        f.disk.stat(&at(r"C:\work\one")).is_ok(),
        "it is where it was"
    );

    // One that is pinned moves there, and two go together. The header is the first place.
    let header = f.at_row("nav.pinned", 0.5);
    f.enter(&[r"C:\work\two", r"C:\work\plans"], header);
    assert_eq!(text(&f.over(header)), "Pin 2 folders");
    f.drops(header);
    assert!(f.order().starts_with("two plans work team one old"));

    // Files are not taken, nor is a folder with a file.
    let edge = f.at_row("nav.pinned:work", 0.1);
    for paths in [&[r"C:\work\a.txt"][..], &[r"C:\work\one", r"C:\work\a.txt"]] {
        f.enter(paths, edge);
        assert_eq!(f.over(edge), DropAnswer::NO);
        assert!(!f.shows("nav.line"));
        f.drops(edge);
        assert!(f.order().starts_with("two plans work team one old"));
    }
}
