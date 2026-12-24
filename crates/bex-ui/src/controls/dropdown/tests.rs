use std::{cell::RefCell, rc::Rc};

use gpui::{App, TestAppContext, px};

use super::*;
use crate::controls::menu::tests::{Fixture, fixture};

struct Field {
    f: Fixture,
    chosen: Rc<RefCell<Vec<usize>>>,
    handle: FocusHandle,
}

/// A dropdown whose owner takes every choice.
fn field(
    names: &'static [&'static str],
    current: Option<usize>,
    build: impl Fn(Dropdown) -> Dropdown + 'static,
    cx: &mut TestAppContext,
) -> Field {
    let mut f = fixture(cx);
    let chosen = Rc::new(RefCell::new(Vec::new()));
    let handle = f.cx.update(|_, cx| cx.focus_handle());
    let (calls, focus) = (chosen.clone(), handle.clone());
    let value = Rc::new(RefCell::new(current));
    f.draw(move |_: &mut Window, _: &mut App| {
        let (calls, value) = (calls.clone(), value.clone());
        let current = *value.borrow();
        build(
            Dropdown::new("theme", "Theme", names.iter().copied())
                .current(current)
                .track_focus(&focus)
                .on_change(move |to, window, _| {
                    calls.borrow_mut().push(to);
                    *value.borrow_mut() = Some(to);
                    window.refresh();
                }),
        )
    });
    Field { f, chosen, handle }
}

impl Field {
    fn has_keyboard(&mut self) -> bool {
        let handle = self.handle.clone();
        self.f.cx.update(|window, _| handle.is_focused(window))
    }

    fn focus(&mut self) {
        let handle = self.handle.clone();
        self.f.cx.update(|window, cx| window.focus(&handle, cx));
        self.f.settle();
    }
}

const NAMES: &[&str] = &["Use system setting", "Light", "Dark"];

#[gpui::test]
fn it_opens_with_the_current_choice_over_the_box(cx: &mut TestAppContext) {
    let mut d = field(NAMES, Some(1), |dropdown| dropdown, cx);
    let bounds = d.f.cx.debug_bounds("theme").expect("it is drawn");
    assert_eq!(bounds.size.height, px(32.));
    d.f.click("theme");
    assert!(d.f.is_open());
    assert_eq!(d.f.highlighted().as_deref(), Some("Light"));
    assert_eq!(d.f.ring(), None, "a click opened it");
    let menu = d.f.cx.debug_bounds("menu").expect("it is open");
    assert_eq!(menu.left(), bounds.left());
    assert_eq!(menu.size.width, bounds.size.width);
    let light = d.f.cx.debug_bounds("menu.choice:1").expect("a choice");
    assert_eq!(light.center().y, bounds.center().y);

    d.f.click("menu.choice:2");
    assert!(!d.f.is_open());
    assert_eq!(d.chosen.take(), [2]);
    assert!(d.has_keyboard(), "a click gives it the keyboard");

    d.f.click("theme");
    assert_eq!(d.f.highlighted().as_deref(), Some("Dark"));
    d.f.click("menu.choice:2");
    assert!(d.chosen.take().is_empty(), "nothing has changed");
}

#[gpui::test]
fn keys_change_it_and_open_it(cx: &mut TestAppContext) {
    let mut d = field(NAMES, Some(0), |dropdown| dropdown, cx);
    d.focus();
    d.f.keys("down down down");
    assert_eq!(d.chosen.take(), [1, 2], "it does not go around");
    d.f.keys("home l end up");
    assert_eq!(d.chosen.take(), [0, 1, 2, 1]);
    assert!(!d.f.is_open());

    for open in ["enter", "space", "alt-down", "f4"] {
        d.f.keys(open);
        assert!(d.f.is_open(), "{open}");
        assert_eq!(d.f.highlighted().as_deref(), Some("Light"));
        assert_eq!(d.f.ring().as_deref(), Some("Light"));
        d.f.keys("down escape");
        assert!(!d.f.is_open());
        assert!(d.has_keyboard());
        assert!(d.chosen.take().is_empty(), "Esc changes nothing");
    }
    d.f.keys("enter d");
    assert!(d.f.is_open(), "in a list a letter only looks");
    d.f.keys("enter");
    assert_eq!(d.chosen.take(), [2]);
}

#[gpui::test]
fn the_keys_that_open_the_list_close_it(cx: &mut TestAppContext) {
    let mut d = field(NAMES, Some(0), |dropdown| dropdown, cx);
    d.focus();
    for key in ["f4", "alt-down", "alt-up"] {
        d.f.keys(key);
        assert!(d.f.is_open(), "{key}");
        d.f.keys("down");
        d.f.keys(key);
        assert!(!d.f.is_open(), "{key}");
        assert!(d.has_keyboard(), "{key}");
        assert!(d.chosen.take().is_empty(), "{key} changes nothing");
    }
    d.f.keys("alt-f4");
    assert!(!d.f.is_open(), "this one is for the window");
}

#[gpui::test]
fn a_disabled_choice_is_passed_by(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    let chosen = Rc::new(RefCell::new(Vec::new()));
    let calls = chosen.clone();
    let handle = f.cx.update(|_, cx| cx.focus_handle());
    let focus = handle.clone();
    f.draw(move |_, _| {
        let calls = calls.clone();
        Dropdown::new(
            "size",
            "Size",
            [
                Choice::new("Small"),
                Choice::new("Medium").disabled(true),
                Choice::new("Large"),
            ],
        )
        .placeholder("Choose a size")
        .track_focus(&focus)
        .on_change(move |to, _, _| calls.borrow_mut().push(to))
    });
    f.cx.update(|window, cx| window.focus(&handle, cx));
    f.keys("down m up");
    assert_eq!(chosen.take(), [0, 2], "nothing was chosen before each key");
    f.click("size");
    assert_eq!(f.highlighted(), None);
    f.click("menu.choice:1");
    assert!(f.is_open() && chosen.take().is_empty());
    f.keys("home down");
    assert_eq!(f.highlighted().as_deref(), Some("Large"));
}

#[gpui::test]
fn many_choices_scroll_to_the_current_one(cx: &mut TestAppContext) {
    let mut f = fixture(cx);
    f.draw(|_, _| {
        Dropdown::new("many", "Many", (0..200).map(|n| format!("Choice {n}"))).current(Some(100))
    });
    f.click("many");
    let bounds = f.cx.debug_bounds("many").expect("it is drawn");
    let row = f.cx.debug_bounds("menu.choice:100").expect("in view");
    assert_eq!(row.center().y, bounds.center().y);
    assert!(!f.shown("menu.choice:0"));
}
