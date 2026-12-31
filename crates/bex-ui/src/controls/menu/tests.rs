use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, DismissEvent, Entity, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, Modifiers, MouseButton,
    ParentElement as _, Pixels, Point, Render, Role, Styled as _, Subscription, Task,
    TestAppContext, VisualTestContext, Window, anchored, div, point, px, size,
};

use super::*;
use crate::{ControlExt as _, Theme, ThemeChoice};

type Draw = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Shows a menu as the overlay stack does: it takes the keyboard and gives it back.
struct Host {
    list: FocusHandle,
    control: Option<Draw>,
    open: Option<(Entity<Menu>, Point<Pixels>, Subscription)>,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let control = self.control.clone().map(|draw| draw(window, cx));
        div()
            .size_full()
            .child(div().id("list").track_focus(&self.list).size(px(20.)))
            .children(control.map(|control| div().p(px(180.)).flex().child(control)))
            .children(
                self.open
                    .as_ref()
                    .map(|(menu, at, _)| anchored().position(*at).child(menu.clone())),
            )
    }
}

pub(in crate::controls) struct Fixture {
    host: Entity<Host>,
    chosen: Rc<RefCell<Vec<String>>>,
    pub(in crate::controls) cx: VisualTestContext,
}

pub(in crate::controls) fn fixture(cx: &mut TestAppContext) -> Fixture {
    cx.update(|cx| {
        Theme::init(ThemeChoice::Light, cx);
        let bind = |keys: &'static str, key: MenuKey| KeyBinding::new(keys, key, Some("Menu"));
        cx.bind_keys([
            bind("up", MenuKey::Up),
            bind("down", MenuKey::Down),
            bind("left", MenuKey::Left),
            bind("right", MenuKey::Right),
            bind("home", MenuKey::First),
            bind("end", MenuKey::Last),
            bind("enter", MenuKey::Choose),
            bind("space", MenuKey::Choose),
            bind("escape", MenuKey::Dismiss),
        ]);
    });
    let window = cx.add_window(|_, cx| Host {
        list: cx.focus_handle(),
        control: None,
        open: None,
    });
    let host = window.root(cx).expect("the window is open");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(800.), px(600.)));
    let mut fixture = Fixture {
        host,
        chosen: Rc::default(),
        cx,
    };
    let list = fixture
        .host
        .read_with(&fixture.cx, |host, _| host.list.clone());
    fixture.cx.update(|window, cx| window.focus(&list, cx));
    fixture.settle();
    fixture
}

fn present(
    host: &Entity<Host>,
    menu: Entity<Menu>,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let focus = menu.focus_handle(cx);
    let before = window.focused(cx);
    window.focus(&focus, cx);
    host.update(cx, |host, cx| {
        let closed = cx.subscribe_in(
            &menu,
            window,
            move |host, _, _: &DismissEvent, window, cx| {
                host.open = None;
                if let Some(before) = &before {
                    window.focus(before, cx);
                }
                cx.notify();
            },
        );
        host.open = Some((menu, at, closed));
        cx.notify();
    });
}

impl Fixture {
    pub(in crate::controls) fn settle(&mut self) {
        // GPUI goes on drawing for a second after a burst of input.
        for _ in 0..1500 {
            self.cx.run_until_parked();
            if !self.cx.platform_window().simulate_scheduled_frame() {
                return;
            }
            self.cx.scheduler().advance_clock(Duration::from_millis(1));
        }
        panic!("the menu never comes to rest");
    }

    pub(in crate::controls) fn wait(&mut self, millis: u64) {
        self.cx
            .scheduler()
            .advance_clock(Duration::from_millis(millis));
        self.settle();
    }

    pub(in crate::controls) fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    /// An item that writes its id down when it is chosen.
    fn item(&self, name: &str) -> MenuItem {
        let chosen = self.chosen.clone();
        let id = name.to_lowercase();
        MenuItem::new(id.clone(), name.to_owned())
            .on_choose(move |_, _| chosen.borrow_mut().push(id.clone()))
    }

    fn open(&mut self, entries: Vec<MenuEntry>, by_keyboard: bool) {
        self.show(point(px(100.), px(100.)), move |cx| {
            Menu::new("Test", entries, cx).by_keyboard(by_keyboard)
        });
    }

    fn show(&mut self, at: Point<Pixels>, build: impl FnOnce(&mut Context<Menu>) -> Menu) {
        let host = self.host.clone();
        self.cx.update(|window, cx| {
            let menu = cx.new(build);
            present(&host, menu, at, window, cx);
        });
        self.settle();
    }

    /// Draws a control that opens menus by itself.
    pub(in crate::controls) fn draw<E: IntoElement>(
        &mut self,
        control: impl Fn(&mut Window, &mut App) -> E + 'static,
    ) {
        let host = self.host.clone();
        self.cx.update(|_, cx| {
            let shows = host.clone();
            Menu::set_presenter(cx, move |menu, place, window, cx| {
                let MenuPlace::Over(at) = place else {
                    panic!("the choices of a dropdown lie over it");
                };
                present(&shows, menu, at, window, cx);
            });
            host.update(cx, |host, cx| {
                host.control = Some(Rc::new(move |window, cx| {
                    control(window, cx).into_any_element()
                }));
                cx.notify();
            });
        });
        self.settle();
    }

    pub(in crate::controls) fn is_open(&self) -> bool {
        self.host.read_with(&self.cx, |host, _| host.open.is_some())
    }

    /// Draws one frame, in which `id` has to be, and sees that nothing is animated after it. One more is allowed, for
    /// what was measured in the first.
    fn complete_in_one_frame(&mut self, id: &'static str) -> Bounds<Pixels> {
        self.cx.run_until_parked();
        self.cx.platform_window().simulate_scheduled_frame();
        let first = self.cx.debug_bounds(id).expect("it is in the first frame");
        let mut more = 0;
        while self.cx.platform_window().frame_scheduled() {
            more += 1;
            assert!(more < 2, "it is animated");
            self.cx.platform_window().simulate_scheduled_frame();
            self.cx.run_until_parked();
        }
        self.wait(200);
        assert_eq!(self.cx.debug_bounds(id), Some(first), "it does not travel");
        first
    }

    /// A submenu "Lazy" with one item "Late", which is there this long after it was asked for. Counts how often that is.
    fn lazy(&self, takes: u64) -> (MenuEntry, Rc<Cell<usize>>) {
        let late: MenuEntry = self.item("Late").into();
        let asked = Rc::new(Cell::new(0));
        let count = asked.clone();
        let load: LazyEntries = Rc::new(move |_, cx| {
            count.set(count.get() + 1);
            let late = late.clone();
            let timer = cx.background_executor().timer(Duration::from_millis(takes));
            cx.foreground_executor().spawn(async move {
                timer.await;
                vec![late]
            })
        });
        let item = MenuItem::new("lazy", "Lazy").kind(MenuItemKind::LazySubmenu(load));
        (item.into(), asked)
    }

    /// Goes on for this long and looks at every step. Says whether "Loading…" was there in one.
    fn says_loading_within(&mut self, millis: u64) -> bool {
        (0..millis / 5).fold(false, |said, _| {
            self.wait(5);
            self.shown("menu.loading") || said
        })
    }

    fn list_has_keyboard(&mut self) -> bool {
        let list = self.host.read_with(&self.cx, |host, _| host.list.clone());
        self.cx.update(|window, _| list.is_focused(window))
    }

    pub(in crate::controls) fn shown(&mut self, id: &str) -> bool {
        let id: &'static str = String::leak(id.to_owned());
        self.cx.debug_bounds(id).is_some()
    }

    fn center(&mut self, id: &str) -> Point<Pixels> {
        let id: &'static str = String::leak(id.to_owned());
        self.cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} is not on the screen"))
            .center()
    }

    fn move_to(&mut self, at: Point<Pixels>) {
        self.cx.simulate_mouse_move(at, None, Modifiers::none());
        self.settle();
    }

    pub(in crate::controls) fn hover(&mut self, id: &str) {
        let at = self.center(id);
        self.move_to(at);
    }

    pub(in crate::controls) fn click(&mut self, id: &str) {
        let at = self.center(id);
        self.move_to(at);
        self.cx.simulate_click(at, Modifiers::none());
        self.settle();
    }

    /// The names of the highlighted items, from the first menu to the deepest one, and which have the focus ring.
    fn highlights(&mut self) -> Vec<(String, bool)> {
        let mut menu = self
            .host
            .read_with(&self.cx, |host, _| host.open.as_ref().unwrap().0.clone());
        let mut names = Vec::new();
        loop {
            let (name, ring, next) = menu.read_with(&self.cx, |menu, _| menu.for_tests());
            names.extend(name.map(|name| (name, ring)));
            match next {
                Some(next) => menu = next,
                None => return names,
            }
        }
    }

    /// The name of the highlighted item, in the deepest menu that has one.
    pub(in crate::controls) fn highlighted(&mut self) -> Option<String> {
        self.highlights().pop().map(|(name, _)| name)
    }

    /// The name of the item with the focus ring. There is never more than one.
    pub(in crate::controls) fn ring(&mut self) -> Option<String> {
        let mut rings = self.highlights();
        rings.retain(|(_, ring)| *ring);
        assert!(rings.len() < 2, "{rings:?}");
        rings.pop().map(|(name, _)| name)
    }

    fn chosen(&mut self) -> Vec<String> {
        self.chosen.take()
    }
}

#[test]
fn separators_that_separate_nothing_are_left_out() {
    let item = || MenuEntry::from(MenuItem::new("a", "A"));
    let kinds = |entries: Vec<MenuEntry>| {
        tidy(entries)
            .iter()
            .map(|entry| if entry.items().is_empty() { '-' } else { 'a' })
            .collect::<String>()
    };
    use MenuEntry::{IconRow, Separator};
    assert_eq!(kinds(vec![Separator, item(), Separator]), "a");
    assert_eq!(
        kinds(vec![
            item(),
            Separator,
            IconRow(Vec::new()),
            Separator,
            item()
        ]),
        "a-a"
    );
    assert_eq!(kinds(vec![Separator, Separator]), "");
}

#[gpui::test]
fn arrows_go_around_and_enter_or_space_choose(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = |f: &Fixture| -> Vec<MenuEntry> {
        vec![
            f.item("Open").into(),
            MenuEntry::Separator,
            f.item("Copy").disabled(true).into(),
            f.item("Rename").into(),
        ]
    };
    let list = entries(&f);
    f.open(list, true);
    assert_eq!(f.highlighted().as_deref(), Some("Open"), "a key opened it");
    f.keys("down");
    assert_eq!(
        f.highlighted().as_deref(),
        Some("Rename"),
        "keys pass a greyed out item by"
    );
    f.keys("down");
    assert_eq!(f.highlighted().as_deref(), Some("Open"));
    f.keys("up");
    assert_eq!(f.highlighted().as_deref(), Some("Rename"));
    f.keys("home");
    assert_eq!(f.highlighted().as_deref(), Some("Open"));
    f.keys("end space");
    assert_eq!(f.chosen(), ["rename"]);
    assert!(!f.is_open());
    assert!(f.list_has_keyboard());

    let list = entries(&f);
    f.open(list, false);
    assert_eq!(f.highlighted(), None, "the pointer opened it");
    f.keys("down enter");
    assert_eq!(f.chosen(), ["open"]);
}

#[gpui::test]
fn a_menu_with_only_greyed_items_can_still_be_read(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = vec![
        f.item("One").disabled(true).into(),
        f.item("Two").disabled(true).into(),
    ];
    f.open(entries, true);
    assert_eq!(f.highlighted().as_deref(), Some("One"));
    f.keys("down");
    assert_eq!(f.highlighted().as_deref(), Some("Two"));
    f.keys("enter");
    assert!(f.is_open() && f.chosen().is_empty(), "but not chosen");
}

#[gpui::test]
fn only_the_keyboard_draws_the_focus_ring(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let inner = vec![f.item("Inside").into()];
    let entries = |f: &Fixture| -> Vec<MenuEntry> {
        vec![
            f.item("First").into(),
            MenuItem::new("more", "More").submenu(inner.clone()).into(),
        ]
    };
    let list = entries(&f);
    f.open(list, true);
    assert_eq!(f.ring().as_deref(), Some("First"));
    f.hover("menu.more");
    assert_eq!(f.highlighted().as_deref(), Some("More"));
    assert_eq!(f.ring(), None, "the pointer is there to see");
    f.keys("up");
    assert_eq!(f.ring().as_deref(), Some("First"));
    // One for the whole menu: the item that leads to the submenu only stays lit.
    f.keys("down right");
    assert_eq!(f.highlights().len(), 2);
    assert_eq!(f.ring().as_deref(), Some("Inside"));
    f.keys("left");
    assert_eq!(f.ring().as_deref(), Some("More"));
}

#[gpui::test]
fn letters_choose_or_look_for_the_next_name(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = |f: &Fixture| -> Vec<MenuEntry> {
        vec![
            f.item("Open").into(),
            f.item("Copy").into(),
            f.item("Cut").into(),
            f.item("Zip").disabled(true).into(),
        ]
    };
    let list = entries(&f);
    f.open(list, true);
    f.keys("c");
    assert_eq!(f.highlighted().as_deref(), Some("Copy"), "two have it");
    f.keys("c");
    assert_eq!(f.highlighted().as_deref(), Some("Cut"));
    f.keys("c z x");
    assert_eq!(f.highlighted().as_deref(), Some("Copy"));
    f.keys("shift-o");
    assert_eq!(f.chosen(), ["open"], "only one has it");
    assert!(!f.is_open());
}

#[gpui::test]
fn the_keyboard_goes_into_submenus_and_back(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let deepest = vec![f.item("Zip").into()];
    let inner = vec![
        f.item("One").into(),
        MenuItem::new("deep", "Deep").submenu(deepest).into(),
    ];
    let entries = |f: &Fixture| {
        vec![
            MenuItem::new("more", "More").submenu(inner.clone()).into(),
            f.item("Last").into(),
        ]
    };
    let list = entries(&f);
    f.open(list, true);
    f.keys("right");
    assert_eq!(f.highlighted().as_deref(), Some("One"));
    f.keys("down right");
    assert_eq!(f.highlighted().as_deref(), Some("Zip"));
    f.keys("left");
    assert_eq!(f.highlighted().as_deref(), Some("Deep"));
    f.keys("escape");
    assert_eq!(
        f.highlighted().as_deref(),
        Some("More"),
        "Esc closes one menu"
    );
    f.keys("left");
    assert!(
        f.is_open(),
        "there is nothing to the left of the first menu"
    );
    f.keys("enter down enter enter");
    assert_eq!(f.chosen(), ["zip"]);
    assert!(!f.is_open());
    assert!(f.list_has_keyboard());

    let list = entries(&f);
    f.open(list, true);
    f.keys("right escape escape");
    assert!(!f.is_open());
    assert!(f.list_has_keyboard());
}

#[gpui::test]
fn only_the_menu_with_the_keyboard_has_an_active_item(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    f.cx.simulate_accessibility_activation();
    // As in the gallery: menus that are only looked at, in something that has the keyboard. GPUI stops a debug build in
    // which two of its elements claim to be the active one.
    let still: [Entity<Menu>; 2] = std::array::from_fn(|_| {
        let entries = vec![f.item("One").into(), f.item("Two").into()];
        f.cx.update(|_, cx| cx.new(|cx| Menu::new("Test", entries, cx).by_keyboard(true)))
    });
    let page = f.cx.update(|_, cx| cx.focus_handle());
    let focus = page.clone();
    f.draw(move |_, _| {
        div()
            .control("page", Role::Group, "Page")
            .track_focus(&focus)
            .children(still.iter().enumerate().map(|(ix, menu)| {
                // Their items have the same ids.
                div().id(("menu", ix)).child(menu.clone())
            }))
    });
    f.cx.update(|window, cx| window.focus(&page, cx));
    f.settle();
    assert!(f.shown("menu.one"));

    let inner = vec![f.item("Three").into(), f.item("Four").into()];
    f.open(
        vec![MenuItem::new("more", "More").submenu(inner).into()],
        true,
    );
    f.keys("right down");
    let tree =
        f.cx.update(|window, _| window.debug_a11y_tree_json())
            .expect("accessibility is on");
    for id in ["menu", "menu.more", "menu.sub", "menu.four"] {
        assert!(
            tree.contains(&format!("Name(\\\"{id}\\\")")),
            "{id}: {tree}"
        );
    }
}

#[gpui::test]
fn left_and_right_go_through_the_row_of_icons(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let verb = |f: &Fixture, name: &str| f.item(name).icon(IconName::Copy);
    let row = MenuEntry::IconRow(vec![verb(&f, "Cut"), verb(&f, "Copy"), verb(&f, "Delete")]);
    let open = f.item("Open").into();
    f.open(vec![row, MenuEntry::Separator, open], true);
    assert_eq!(f.highlighted().as_deref(), Some("Cut"));
    f.keys("left right right right");
    assert_eq!(f.highlighted().as_deref(), Some("Delete"));
    f.keys("down up");
    assert_eq!(f.highlighted().as_deref(), Some("Cut"));
    f.click("menu.copy");
    assert_eq!(f.chosen(), ["copy"]);
}

#[gpui::test]
fn verbs_stand_from_the_left_and_keys_pass_greyed_ones_by(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let verb = |f: &Fixture, name: &str| f.item(name).icon(IconName::Copy);
    let row = MenuEntry::IconRow(vec![
        verb(&f, "Cut").disabled(true),
        verb(&f, "Copy"),
        verb(&f, "Rename").disabled(true),
        verb(&f, "Delete"),
    ]);
    let wide = f
        .item("Something with a name that makes the menu wide")
        .into();
    f.open(vec![row, MenuEntry::Separator, wide], true);
    assert_eq!(f.highlighted().as_deref(), Some("Copy"));
    f.keys("left");
    assert_eq!(f.highlighted().as_deref(), Some("Copy"));
    f.keys("right");
    assert_eq!(f.highlighted().as_deref(), Some("Delete"));
    f.keys("right down up");
    assert_eq!(f.highlighted().as_deref(), Some("Copy"));

    let menu = f.cx.debug_bounds("menu").expect("it is open");
    let cells = ["cut", "copy", "rename", "delete"].map(|id| {
        let id: &'static str = String::leak(format!("menu.{id}"));
        f.cx.debug_bounds(id).expect("a verb")
    });
    for (column, cell) in cells.iter().enumerate() {
        assert_eq!(cell.size.width, metrics::MENU_VERB_WIDTH);
        assert_eq!(cell.left(), menu.left() + px(3. + 60. * column as f32));
    }
    let last = cells[3];
    f.move_to(point(last.right() - px(2.), last.center().y));
    assert_eq!(f.highlighted().as_deref(), Some("Delete"));
    assert!(last.right() + px(4.) < menu.right());
    f.move_to(point(last.right() + px(4.), last.center().y));
    assert_eq!(f.highlighted(), None, "nothing is beside the last one");
}

#[gpui::test]
fn escape_and_left_close_a_submenu_that_the_pointer_opened(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let inner = vec![f.item("Inside").into()];
    let entries = vec![
        f.item("First").into(),
        MenuItem::new("more", "More").submenu(inner).into(),
    ];
    f.open(entries, false);
    // The keyboard is still in the first menu.
    for key in ["escape", "left"] {
        f.hover("menu.first");
        f.hover("menu.more");
        f.wait(210);
        assert!(f.shown("menu.inside"));
        f.keys(key);
        assert!(f.is_open(), "{key}");
        assert!(!f.shown("menu.inside"), "{key}");
        assert_eq!(f.ring().as_deref(), Some("More"), "{key}");
    }
    f.keys("escape");
    assert!(!f.is_open());
    assert!(f.list_has_keyboard());
}

#[gpui::test]
fn the_pointer_opens_a_submenu_after_a_moment(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let inner = vec![f.item("Inside").into(), f.item("Other").into()];
    let entries = vec![
        f.item("First").into(),
        MenuItem::new("more", "More").submenu(inner).into(),
        f.item("Next").into(),
        f.item("Last").into(),
    ];
    f.open(entries, false);
    f.hover("menu.more");
    assert_eq!(f.highlighted().as_deref(), Some("More"));
    f.wait(110);
    assert!(!f.shown("menu.inside"));
    f.cx.scheduler().advance_clock(Duration::from_millis(15));
    let submenu = f.complete_in_one_frame("menu.sub");
    let row = f.cx.debug_bounds("menu.more").expect("its item");
    assert_eq!(submenu.top(), row.top(), "level with its item");

    // Straight down it goes to the next item, and the submenu closes a moment later.
    f.hover("menu.last");
    assert_eq!(f.highlighted().as_deref(), Some("Last"));
    assert!(f.shown("menu.inside"));
    f.wait(125);
    assert!(!f.shown("menu.inside"));

    f.click("menu.more");
    assert!(f.shown("menu.inside"), "a click does not wait");
    f.click("menu.inside");
    assert_eq!(f.chosen(), ["inside"]);
    assert!(!f.is_open());
    assert!(f.list_has_keyboard());
}

#[gpui::test]
fn the_way_into_a_submenu_may_cross_other_items(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let inner: Vec<MenuEntry> = (0..8).map(|n| f.item(&format!("In{n}")).into()).collect();
    let entries = vec![
        MenuItem::new("more", "More").submenu(inner).into(),
        f.item("Next").into(),
        f.item("Last").into(),
    ];
    f.open(entries, false);
    let more = f.center("menu.more");
    f.move_to(more);
    f.wait(210);
    let target = f.center("menu.in3");
    let submenu = f.cx.debug_bounds("menu.sub").expect("it is open");
    // The steps of a pointer on its way, some of them over "Next" and "Last".
    for step in 1..20 {
        let along = step as f32 / 20.;
        let at = point(
            more.x + (target.x - more.x) * along,
            more.y + (target.y - more.y) * along,
        );
        if submenu.contains(&at) {
            assert!(step > 5 && at.y > f.center("menu.next").y - px(16.));
            break;
        }
        f.move_to(at);
        f.wait(20);
        assert!(f.shown("menu.in3"), "step {step}");
        assert_eq!(f.highlighted().as_deref(), Some("More"), "step {step}");
    }
    f.move_to(target);
    f.wait(400);
    assert_eq!(f.highlighted().as_deref(), Some("In3"));
    f.keys("down");
    assert_eq!(
        f.highlighted().as_deref(),
        Some("In4"),
        "the keys follow the pointer"
    );

    // One that stops on the way means the item it stops on.
    f.move_to(more);
    f.move_to(more + point(px(30.), px(32.)));
    assert_eq!(f.highlighted().as_deref(), Some("More"));
    f.wait(190);
    assert!(f.shown("menu.in3"), "a hand may stop for a moment");
    f.wait(20);
    assert_eq!(f.highlighted().as_deref(), Some("Next"));
    assert!(!f.shown("menu.in3"));
}

#[gpui::test]
fn a_pointer_that_rests_leaves_the_highlight_to_the_keyboard(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries: Vec<MenuEntry> = (0..4).map(|n| f.item(&format!("Item{n}")).into()).collect();
    f.open(entries, false);
    f.hover("menu.item2");
    f.keys("up up");
    assert_eq!(f.highlighted().as_deref(), Some("Item0"));
    let at = f.center("menu.item2");
    f.move_to(at);
    assert_eq!(f.highlighted().as_deref(), Some("Item0"), "it did not move");
    f.move_to(at + point(px(1.), px(0.)));
    assert_eq!(f.highlighted().as_deref(), Some("Item2"));
    f.move_to(point(px(500.), px(500.)));
    assert_eq!(f.highlighted(), None, "it left the menu");
}

#[gpui::test]
fn a_menu_higher_than_the_window_scrolls(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries: Vec<MenuEntry> = (0..500)
        .map(|n| f.item(&format!("Item{n}")).into())
        .collect();
    f.show(point(px(100.), px(8.)), move |cx| {
        Menu::new("Test", entries, cx).by_keyboard(true)
    });
    let menu = f.cx.debug_bounds("menu").expect("it is open");
    assert_eq!(menu.size.height, px(600. - 16.), "as high as the window");
    assert!(f.shown("menu.item0") && !f.shown("menu.item40"));
    f.keys("end");
    assert!(f.shown("menu.item499") && !f.shown("menu.item0"));
    assert!(f.center("menu.item499").y < menu.bottom());
    f.keys("pageup");
    let page = f.highlighted().expect("something is highlighted");
    assert_eq!(page, "Item481");
    f.keys("down home");
    assert!(f.shown("menu.item0"));

    // The wheel takes other items under the pointer.
    f.hover("menu.item3");
    let at = f.center("menu.item3");
    f.cx.simulate_event(gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-320.))),
        ..Default::default()
    });
    f.settle();
    assert_eq!(f.highlighted().as_deref(), Some("Item13"));
    let at = f.center("menu.item13");
    f.cx.simulate_click(at, Modifiers::none());
    f.settle();
    assert_eq!(f.chosen(), ["item13"]);
}

#[gpui::test]
fn a_page_ends_at_the_last_item_that_can_be_chosen(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries: Vec<MenuEntry> = (0..30)
        .map(|n| {
            let greyed = !(2..28).contains(&n);
            f.item(&format!("Item{n}")).disabled(greyed).into()
        })
        .collect();
    f.show(point(px(100.), px(8.)), move |cx| {
        Menu::new("Test", entries, cx).by_keyboard(true)
    });
    assert_eq!(f.highlighted().as_deref(), Some("Item2"));
    f.keys("pagedown pagedown");
    assert_eq!(f.highlighted().as_deref(), Some("Item27"));
    f.keys("pageup pageup");
    assert_eq!(f.highlighted().as_deref(), Some("Item2"));
}

#[gpui::test]
fn entries_can_come_later(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let (lazy, _) = f.lazy(300);
    let nothing: LazyEntries = Rc::new(|_, _| Task::ready(Vec::new()));
    let entries = vec![
        lazy,
        MenuItem::new("none", "None")
            .kind(MenuItemKind::LazySubmenu(nothing))
            .into(),
    ];
    f.open(entries, true);
    f.keys("right");
    assert!(!f.shown("menu.sub"), "they may be there in a moment");
    f.wait(150);
    assert!(f.shown("menu.loading"));
    f.keys("down enter");
    assert!(f.is_open(), "the note can't be chosen");
    f.wait(150);
    assert!(!f.shown("menu.loading"));
    assert_eq!(f.highlighted().as_deref(), Some("Late"));
    f.keys("escape down right");
    assert!(f.shown("menu.empty"));
    f.keys("escape up right");
    f.wait(301);
    f.keys("enter");
    assert_eq!(f.chosen(), ["late"]);
}

#[gpui::test]
fn a_lookup_that_ends_soon_never_says_loading(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = |f: &Fixture, takes| {
        let (lazy, asked) = f.lazy(takes);
        (vec![f.item("First").into(), lazy], asked)
    };
    // With the pointer. The lookup has a head start while it rests.
    let (list, asked) = entries(&f, 200);
    f.open(list, false);
    f.hover("menu.lazy");
    f.wait(30);
    assert_eq!(asked.get(), 0, "it may only be passing");
    f.wait(15);
    assert_eq!(asked.get(), 1);
    assert!(!f.says_loading_within(190));
    assert!(!f.shown("menu.sub"), "nor is there an empty box");
    f.cx.scheduler().advance_clock(Duration::from_millis(15));
    f.complete_in_one_frame("menu.sub");
    assert!(f.shown("menu.late"));
    assert_eq!(asked.get(), 1, "it asks once");
    f.keys("escape escape");

    // With a key.
    let (list, _) = entries(&f, 100);
    f.open(list, true);
    f.keys("down right");
    assert!(!f.says_loading_within(110));
    assert_eq!(f.ring().as_deref(), Some("Late"));
    f.keys("escape escape");

    // One that takes long says so.
    let (list, _) = entries(&f, 1000);
    f.open(list, false);
    f.hover("menu.lazy");
    f.wait(260);
    assert!(!f.shown("menu.sub"));
    f.wait(15);
    assert!(f.shown("menu.loading"));
    f.wait(900);
    assert!(f.shown("menu.late") && !f.shown("menu.loading"));
}

#[gpui::test]
fn keys_wait_for_a_submenu_that_is_not_drawn_yet(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = |f: &Fixture| {
        let (lazy, _) = f.lazy(100);
        vec![lazy, f.item("Next").into()]
    };
    let list = entries(&f);
    f.open(list, true);
    f.keys("right down enter n pagedown");
    assert!(
        f.is_open() && f.chosen().is_empty(),
        "they were not meant for this menu"
    );
    assert_eq!(f.ring().as_deref(), Some("Lazy"), "something has the ring");
    f.wait(110);
    assert_eq!(f.ring().as_deref(), Some("Late"));
    f.keys("enter");
    assert_eq!(f.chosen(), ["late"]);

    for key in ["escape", "left"] {
        let list = entries(&f);
        f.open(list, true);
        f.keys("right");
        f.keys(key);
        f.wait(300);
        assert!(f.is_open() && !f.shown("menu.sub"), "{key} calls it off");
        assert_eq!(f.ring().as_deref(), Some("Lazy"));
        f.keys("down enter");
        assert_eq!(f.chosen(), ["next"]);
    }

    // Nobody can see that the pointer is about to open one, so Esc means the menu.
    let list = entries(&f);
    f.open(list, false);
    f.hover("menu.lazy");
    f.wait(125);
    f.keys("escape");
    assert!(!f.is_open());

    // The pointer moves on before the submenu is there.
    let list = entries(&f);
    f.open(list, false);
    f.hover("menu.lazy");
    f.wait(125);
    f.hover("menu.next");
    assert_eq!(f.highlighted().as_deref(), Some("Next"));
    f.wait(300);
    assert!(!f.shown("menu.sub"));

    // A key goes into one that the pointer is opening.
    f.hover("menu.lazy");
    f.wait(125);
    f.keys("right");
    f.wait(100);
    assert_eq!(f.ring().as_deref(), Some("Late"));
}

#[gpui::test]
fn a_pointer_that_passes_slowly_opens_nothing(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let (lazy, asked) = f.lazy(0);
    let inner = vec![f.item("Inside").into()];
    let entries = vec![
        lazy,
        MenuItem::new("more", "More").submenu(inner).into(),
        f.item("Last").into(),
    ];
    f.open(entries, false);
    // Three pixels every 20 ms: over 200 ms on each item.
    let row = f.cx.debug_bounds("menu.lazy").expect("an item");
    let last = f.center("menu.last");
    let mut at = point(row.center().x, row.top() + px(1.));
    while at.y < last.y {
        f.move_to(at);
        f.wait(20);
        assert!(!f.shown("menu.sub"), "{at:?}");
        at.y += px(3.);
    }
    assert_eq!(asked.get(), 0);

    // It stops, and trembles a little.
    let more = f.center("menu.more");
    f.move_to(more - point(px(0.), px(8.)));
    f.wait(100);
    f.move_to(more);
    f.wait(60);
    f.move_to(more + point(px(1.), px(-2.)));
    f.wait(50);
    assert!(!f.shown("menu.inside"));
    f.wait(15);
    assert!(f.shown("menu.inside"));

    // Slowly up over an item with a submenu of its own: the open one closes, and the next one waits for a rest.
    let lazy = f.center("menu.lazy");
    let mut opened = Vec::new();
    for step in 0..9 {
        f.move_to(lazy + point(px(0.), px(12. - 3. * step as f32)));
        f.wait(20);
        opened.push((f.shown("menu.inside"), f.shown("menu.late")));
    }
    assert_eq!(opened.first(), Some(&(true, false)));
    assert_eq!(opened.last(), Some(&(false, false)));
    f.wait(125);
    assert!(f.shown("menu.late"));
}

#[gpui::test]
fn along_an_item_is_the_way_into_its_submenu(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let inner = vec![f.item("Inside").into()];
    f.open(
        vec![MenuItem::new("more", "More").submenu(inner).into()],
        false,
    );
    let row = f.cx.debug_bounds("menu.more").expect("an item");
    for step in 0..7 {
        f.move_to(point(
            row.left() + px(10. + 15. * step as f32),
            row.center().y,
        ));
        f.wait(20);
    }
    assert!(f.shown("menu.inside"), "it need not stop");
}

#[gpui::test]
fn a_press_with_the_pointer_chooses_once(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = vec![f.item("One").into(), f.item("Two").disabled(true).into()];
    f.open(entries, false);
    f.click("menu.two");
    assert!(f.is_open() && f.chosen().is_empty());
    assert_eq!(f.highlighted().as_deref(), Some("Two"));
    let one = f.center("menu.one");
    f.cx.simulate_mouse_down(one, MouseButton::Left, Modifiers::none());
    f.settle();
    assert!(f.is_open(), "it waits for the button to go up");
    f.cx.simulate_mouse_up(one, MouseButton::Left, Modifiers::none());
    f.settle();
    assert_eq!(f.chosen(), ["one"]);
}

#[gpui::test]
fn a_greyed_out_item_says_why(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let entries = vec![
        f.item("One").into(),
        f.item("Two")
            .disabled_because("Windows uses this file.")
            .into(),
    ];
    f.open(entries, false);
    f.hover("menu.two");
    f.wait(510);
    let visible = |f: &mut Fixture| {
        f.cx.update(|window, cx| {
            let layer = crate::TooltipLayer::of(window, cx);
            layer.read(cx).is_visible()
        })
    };
    assert!(visible(&mut f));
    f.hover("menu.one");
    assert!(!visible(&mut f));
}

#[gpui::test]
fn an_icon_that_comes_later_has_its_place_already(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let icon = Rc::new(Cell::new(IconName::Folder));
    let asked = Rc::new(Cell::new(0));
    let (now, count) = (icon.clone(), asked.clone());
    let item = MenuItem::new("app", "Paint").icon_later(move || {
        count.set(count.get() + 1);
        now.get().into()
    });
    f.open(vec![item.into()], false);
    let place = f.center("menu.app");
    let before = asked.get();
    assert!(before > 0);
    icon.set(IconName::Copy);
    f.cx.update(|window, _| window.refresh());
    f.settle();
    assert!(asked.get() > before, "asked again when it is drawn again");
    assert_eq!(f.center("menu.app"), place);
}
