use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    AppContext as _, Bounds, Entity, ListHorizontalSizingBehavior, Modifiers, TestAppContext,
    TestBackgroundExecutorExt as _, UniformListScrollHandle, VisualTestContext, point, px, size,
    uniform_list,
};

use super::*;
use crate::{
    Theme, ThemeChoice,
    controls::{at_once, press_and_move},
};

/// A header with one row under it, as a list has it.
struct Host {
    header: Entity<ColumnHeader>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.header.read(cx);
        let cells: Vec<_> = header
            .columns()
            .iter()
            .map(|column| {
                column
                    .cell()
                    .h(px(28.))
                    .control(format!("cell.{}", column.key), Role::Label, "x")
            })
            .collect();
        let row = div()
            .flex()
            .ml(metrics::LIST_MARGIN_START)
            .mr(metrics::LIST_MARGIN_END)
            .min_w(header.row_width())
            .children(cells);
        div().size_full().child(self.header.clone()).child(row)
    }
}

struct Fixture {
    header: Entity<ColumnHeader>,
    events: Rc<RefCell<Vec<ColumnHeaderEvent>>>,
    cx: VisualTestContext,
}

fn fixture(cx: &mut TestAppContext) -> Fixture {
    cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
    let window = cx.add_window(|_, cx| {
        let header = cx.new(|cx| {
            ColumnHeader::new(
                "header",
                vec![
                    Column::main("name", "Name"),
                    Column::new("modified", "Date modified", px(156.)).descending_first(),
                    Column::new("type", "Type", px(184.)),
                    Column::new("size", "Size", px(92.))
                        .right_aligned()
                        .descending_first(),
                ],
                cx,
            )
        });
        cx.observe(&header, |_, _, cx| cx.notify()).detach();
        Host { header }
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(820.), px(200.)));
    let header = window
        .read_with(&cx, |host, _| host.header.clone())
        .expect("the window is open");
    let events = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&header, move |_, event: &ColumnHeaderEvent, _| {
            events.borrow_mut().push(event.clone());
        })
        .detach();
    });
    let mut fixture = Fixture { header, events, cx };
    fixture.settle();
    fixture
}

impl Fixture {
    /// Draws the frames that were asked for, as the real window does.
    fn settle(&mut self) {
        self.cx.run_until_parked();
        while self.cx.platform_window().simulate_scheduled_frame() {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(Duration::from_millis(1));
        }
    }

    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            self.settle();
        }
    }

    fn bounds(&mut self, id: &'static str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} is not on the screen"))
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        let none = Modifiers::none();
        self.cx.simulate_mouse_down(from, MouseButton::Left, none);
        self.settle();
        let half = point((from.x + to.x) / 2., (from.y + to.y) / 2.);
        self.cx.simulate_mouse_move(half, MouseButton::Left, none);
        self.cx.simulate_mouse_move(to, MouseButton::Left, none);
        self.settle();
        self.check_lines();
        self.cx.simulate_mouse_up(to, MouseButton::Left, none);
        self.settle();
        self.check_lines();
    }

    /// Every cell of the row is exactly under its header.
    fn check_lines(&mut self) {
        for (header, cell) in [
            ("header.name", "cell.name"),
            ("header.modified", "cell.modified"),
            ("header.type", "cell.type"),
            ("header.size", "cell.size"),
        ] {
            let (header, cell) = (self.bounds(header), self.bounds(cell));
            assert_eq!((header.left(), header.right()), (cell.left(), cell.right()));
        }
    }

    fn take(&mut self) -> Vec<ColumnHeaderEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }

    fn order(&mut self) -> Vec<String> {
        self.header.read_with(&self.cx, |header, _| {
            header
                .columns()
                .iter()
                .map(|column| column.key.to_string())
                .collect()
        })
    }
}

fn sort(column: &'static str, descending: bool) -> ColumnHeaderEvent {
    ColumnHeaderEvent::Sort {
        column: column.into(),
        descending,
    }
}

#[test]
fn one_column_takes_the_room_that_is_left() {
    let columns = [
        Column::main("name", "Name"),
        Column::new("size", "Size", px(92.)),
    ];
    assert_eq!(widths(&columns, px(400.)), [px(308.), px(92.)]);
    assert_eq!(widths(&columns, px(200.)), [px(160.), px(92.)]);
    assert_eq!(widths(&[], px(200.)), []);
}

#[gpui::test]
fn a_click_sorts_and_another_turns_it_around(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    f.check_lines();
    let none = Modifiers::none();
    for (header, expected) in [
        ("header.name", sort("name", false)),
        ("header.name", sort("name", true)),
        ("header.size", sort("size", true)),
        ("header.size", sort("size", false)),
        ("header.modified", sort("modified", true)),
    ] {
        let at = f.bounds(header).center();
        f.cx.simulate_click(at, none);
        f.settle();
        assert_eq!(f.take(), [expected]);
    }
}

#[gpui::test]
fn a_divider_resizes_the_column_before_it(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let name = f.bounds("header.name");
    let before = f.bounds("header.modified");
    // The divider of the date moves with the pointer, and Name keeps the width it had.
    let edge = point(before.right(), before.center().y);
    f.drag(edge, edge + point(px(30.), px(300.)));
    assert_eq!(f.bounds("header.modified").size.width, px(186.));
    assert_eq!(f.bounds("header.modified").left(), before.left());
    assert_eq!(f.bounds("header.name"), name);
    assert_eq!(f.take(), [ColumnHeaderEvent::Resized]);

    // Not narrower than the smallest width.
    let edge = point(f.bounds("header.modified").right(), before.center().y);
    f.drag(edge, edge - point(px(500.), px(0.)));
    assert_eq!(f.bounds("header.modified").size.width, px(48.));
    let edge = point(name.right(), before.center().y);
    f.drag(edge, edge - point(px(500.), px(0.)));
    assert_eq!(f.bounds("header.name").size.width, px(160.));
    f.take();

    // A double click asks for the content, and a press alone changes nothing.
    let edge = point(f.bounds("header.type").right() - px(3.), before.center().y);
    for click_count in 1..=2 {
        f.cx.simulate_event(MouseDownEvent {
            position: edge,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        f.cx.simulate_mouse_up(edge, MouseButton::Left, Modifiers::none());
    }
    assert_eq!(
        f.take(),
        [ColumnHeaderEvent::Fit {
            column: "type".into()
        }]
    );
    f.header.update_in(&mut f.cx, |header, window, cx| {
        header.fit("type", px(250.), window, cx);
    });
    f.settle();
    assert_eq!(f.bounds("header.type").size.width, px(267.));
    // An empty column still shows its name.
    f.header.update_in(&mut f.cx, |header, window, cx| {
        header.fit("modified", px(0.), window, cx);
    });
    f.settle();
    assert!(f.bounds("header.modified").size.width > px(48.));
    f.check_lines();
}

#[gpui::test]
fn a_header_moves_its_column(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let (size_header, modified) = (f.bounds("header.size"), f.bounds("header.modified"));
    f.drag(
        size_header.center(),
        modified.center() - point(px(40.), px(0.)),
    );
    assert_eq!(f.order(), ["name", "size", "modified", "type"]);
    assert_eq!(f.take(), [ColumnHeaderEvent::Moved], "and it is not sorted");

    // Not in front of Name, and Name itself stays.
    let from = f.bounds("header.type").center();
    f.drag(from, point(px(2.), from.y));
    assert_eq!(f.order(), ["name", "type", "size", "modified"]);
    f.take();
    let from = f.bounds("header.name").center();
    f.drag(from, point(px(700.), from.y));
    assert_eq!(f.order(), ["name", "type", "size", "modified"]);
    // Far from the header it goes back.
    let from = f.bounds("header.modified").center();
    f.drag(from, point(px(300.), px(190.)));
    assert_eq!(f.order(), ["name", "type", "size", "modified"]);
    assert!(!f.take().contains(&ColumnHeaderEvent::Moved));
}

#[gpui::test]
fn a_drag_is_faster_than_the_next_frame(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let (size_header, modified) = (f.bounds("header.size"), f.bounds("header.modified"));
    let to = modified.center() - point(px(40.), px(0.));
    at_once(press_and_move(&[size_header.center(), to], true), &mut f.cx);
    f.settle();
    assert_eq!(f.order(), ["name", "size", "modified", "type"]);
    assert_eq!(f.take(), [ColumnHeaderEvent::Moved], "and it is not sorted");

    let at = f.bounds("header.type").center();
    at_once(press_and_move(&[at], true), &mut f.cx);
    f.settle();
    assert_eq!(f.take(), [sort("type", false)]);

    let before = f.bounds("header.type");
    let edge = point(before.right(), before.center().y);
    let to = edge + point(px(30.), px(0.));
    at_once(press_and_move(&[edge, to], true), &mut f.cx);
    f.settle();
    let width = f.bounds("header.type").size.width;
    assert_eq!(width, before.size.width + px(30.));
    assert_eq!(f.take(), [ColumnHeaderEvent::Resized]);
}

#[gpui::test]
fn esc_puts_back_what_was_dragged(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let none = Modifiers::none();
    let columns = |f: &Fixture| {
        f.header
            .read_with(&f.cx, |header, _| header.columns().to_vec())
    };
    let before = columns(&f);
    let (size_header, modified) = (f.bounds("header.size"), f.bounds("header.modified"));

    // A header. Coming back over it and letting go is no click either.
    let from = size_header.center();
    f.cx.simulate_mouse_down(from, MouseButton::Left, none);
    f.cx.simulate_mouse_move(modified.center(), MouseButton::Left, none);
    f.keys("escape");
    f.cx.simulate_mouse_move(from, MouseButton::Left, none);
    f.cx.simulate_mouse_up(from, MouseButton::Left, none);
    f.settle();
    assert_eq!((columns(&f), f.take()), (before.clone(), vec![]));

    // A divider. Name fills the room again.
    let edge = point(modified.right(), modified.center().y);
    let to = edge + point(px(30.), px(0.));
    f.cx.simulate_mouse_down(edge, MouseButton::Left, none);
    f.cx.simulate_mouse_move(to, MouseButton::Left, none);
    f.settle();
    assert_ne!(columns(&f), before);
    f.keys("escape");
    assert_eq!(columns(&f), before);
    f.cx.simulate_mouse_move(edge, MouseButton::Left, none);
    f.cx.simulate_mouse_up(edge, MouseButton::Left, none);
    f.settle();
    assert_eq!((columns(&f), f.take()), (before, vec![]));

    // The next click sorts.
    f.cx.simulate_click(from, none);
    f.settle();
    assert_eq!(f.take(), [sort("size", true)]);
}

#[gpui::test]
fn the_keyboard_sorts_and_resizes(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    f.cx.update(|window, cx| {
        let handle = f.header.focus_handle(cx);
        window.focus(&handle, cx);
    });
    f.settle();
    f.keys("right right enter");
    assert_eq!(f.take(), [sort("type", false)]);
    f.keys("space");
    assert_eq!(f.take(), [sort("type", true)]);
    f.keys("end enter home enter left menu");
    let name = f.bounds("header.name");
    let header = f.bounds("header");
    assert_eq!(
        f.take(),
        [
            sort("size", true),
            sort("name", false),
            ColumnHeaderEvent::Menu {
                column: Some("name".into()),
                position: point(name.left(), header.bottom()),
                by_keyboard: true,
            }
        ]
    );
    // Tab goes to the divider of the column the keyboard is on.
    f.keys("right");
    f.settle();
    f.cx.update(|window, cx| window.focus_next(cx));
    f.settle();
    let before = f.bounds("header.modified").size.width;
    f.keys("right right left right");
    assert_eq!(f.bounds("header.modified").size.width, before + px(16.));
    assert_eq!(f.take(), vec![ColumnHeaderEvent::Resized; 4]);
    f.check_lines();
    // The keys of the window are not the divider's.
    f.keys("alt-left ctrl-right shift-left");
    assert_eq!(f.take(), []);
    // The widest one is as wide as the list.
    f.keys("end");
    assert_eq!(f.bounds("header.modified").size.width, px(800.));
    f.keys("home");
    assert_eq!(f.bounds("header.modified").size.width, px(48.));
}

#[gpui::test]
fn the_menu_knows_its_column(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let none = Modifiers::none();
    let at = f.bounds("header.type").center();
    f.cx.simulate_mouse_down(at, MouseButton::Right, none);
    assert_eq!(f.take(), [], "it opens when the button comes up");
    f.cx.simulate_mouse_up(at, MouseButton::Right, none);
    let beside = point(px(818.), at.y);
    f.cx.simulate_mouse_down(beside, MouseButton::Right, none);
    f.cx.simulate_mouse_up(beside, MouseButton::Right, none);
    let menu = |column: Option<&'static str>, position| ColumnHeaderEvent::Menu {
        column: column.map(Into::into),
        position,
        by_keyboard: false,
    };
    assert_eq!(f.take(), [menu(Some("type"), at), menu(None, beside)]);
}

/// The header over a list that scrolls sideways when the columns need more room than there is.
struct Wide {
    header: Entity<ColumnHeader>,
    rows: UniformListScrollHandle,
}

impl Render for Wide {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let header = self.header.clone();
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.header.clone())
            .child(
                uniform_list("rows", 50, move |rows, _, cx| {
                    let header = header.read(cx);
                    rows.map(|row| {
                        header.row().h(px(28.)).child(header.cells().children(
                            header.columns().iter().map(|column| {
                                column
                                    .cell()
                                    .h_full()
                                    .control(format!("{row}.{}", column.key), Role::Label, "x")
                                    .child(Label::new(
                                        "a name that is longer than its column ".repeat(9),
                                    ))
                            }),
                        ))
                    })
                    .collect::<Vec<_>>()
                })
                .flex_1()
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(&self.rows),
            )
    }
}

#[gpui::test]
fn a_narrow_list_scrolls_sideways_with_its_header(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
    let rows = UniformListScrollHandle::new();
    let window = cx.add_window({
        let rows = rows.clone();
        |_, cx| {
            let base = rows.0.borrow().base_handle.clone();
            let header = cx.new(|cx| {
                let columns = vec![
                    Column::main("name", "Name"),
                    Column::new("type", "Type", px(300.)),
                    Column::new("size", "Size", px(92.)).right_aligned(),
                ];
                ColumnHeader::new("header", columns, cx).follow(&base)
            });
            Wide { header, rows }
        }
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.platform_window().simulate_scheduled_frame();
        }
        cx.run_until_parked();
    };
    let check = |cx: &mut VisualTestContext, widths: [f32; 3]| {
        for ((header, cell), width) in [
            ("header.name", "0.name"),
            ("header.type", "0.type"),
            ("header.size", "0.size"),
        ]
        .into_iter()
        .zip(widths)
        {
            let header = cx.debug_bounds(header).expect("the header");
            let cell = cx.debug_bounds(cell).expect("the cell");
            assert_eq!((header.left(), header.right()), (cell.left(), cell.right()));
            assert_eq!(header.size.width, px(width));
        }
    };
    let base = rows.0.borrow().base_handle.clone();
    // Enough room: nothing scrolls, and Name takes what is left.
    cx.simulate_resize(size(px(800.), px(200.)));
    settle(&mut cx);
    assert_eq!(base.max_offset().x, px(0.));
    check(&mut cx, [388., 300., 92.]);
    // 552 for the columns and 20 beside them.
    cx.simulate_resize(size(px(400.), px(200.)));
    settle(&mut cx);
    assert_eq!(base.max_offset().x, px(172.));
    check(&mut cx, [160., 300., 92.]);
    for x in [-100., -172.] {
        base.set_offset(point(px(x), px(0.)));
        cx.update(|window, _| window.refresh());
        settle(&mut cx);
        check(&mut cx, [160., 300., 92.]);
        let name = cx.debug_bounds("0.name").expect("the cell");
        assert_eq!(name.left(), px(4. + x));
    }
}
