use std::{cell::RefCell, rc::Rc};

use gpui::{
    AppContext as _, KeyBinding, Modifiers, TestAppContext, TestBackgroundExecutorExt as _,
    VisualTestContext, div, point, px, size,
};

use super::*;
use crate::{SystemLook, Theme, ThemeChoice};

struct Host {
    field: Entity<TextField>,
    other: FocusHandle,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(div().w(px(200.)).child(self.field.clone()))
            .child(div().id("other").track_focus(&self.other).size(px(20.)))
    }
}

struct Fixture {
    field: Entity<TextField>,
    other: FocusHandle,
    events: Rc<RefCell<Vec<TextFieldEvent>>>,
    cx: VisualTestContext,
}

fn fixture(
    cx: &mut TestAppContext,
    build: impl FnOnce(TextField) -> TextField + 'static,
) -> Fixture {
    cx.update(|cx| {
        Theme::init(ThemeChoice::Light, cx);
        let bind =
            |keys: &'static str, action: EditText| KeyBinding::new(keys, action, Some(KEY_CONTEXT));
        cx.bind_keys([
            bind("left", EditText::Move(CaretStep::Left)),
            bind("right", EditText::Move(CaretStep::Right)),
            bind("shift-left", EditText::Select(CaretStep::Left)),
            bind("home", EditText::Move(CaretStep::Start)),
            bind("shift-end", EditText::Select(CaretStep::End)),
            bind("backspace", EditText::Erase(CaretStep::Left)),
            bind("delete", EditText::Erase(CaretStep::Right)),
            bind("ctrl-backspace", EditText::Erase(CaretStep::WordLeft)),
            bind("ctrl-a", EditText::SelectAll),
            bind("ctrl-c", EditText::Copy),
            bind("ctrl-x", EditText::Cut),
            bind("ctrl-v", EditText::Paste),
            bind("ctrl-z", EditText::Undo),
            bind("ctrl-y", EditText::Redo),
            bind("menu", EditText::Menu),
        ]);
    });
    let window = cx.add_window(|window, cx| Host {
        field: cx.new(|cx| build(TextField::new("field", "Name", window, cx))),
        other: cx.focus_handle(),
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(400.), px(200.)));
    let (field, other) = window
        .read_with(&cx, |host, _| (host.field.clone(), host.other.clone()))
        .expect("the window is open");
    let events = Rc::new(RefCell::new(Vec::new()));
    cx.update(|window, cx| {
        let events = events.clone();
        cx.subscribe(&field, move |_, event, _| events.borrow_mut().push(*event))
            .detach();
        let handle = field.focus_handle(cx);
        window.focus(&handle, cx);
    });
    let mut fixture = Fixture {
        field,
        other,
        events,
        cx,
    };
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

    fn text(&mut self) -> String {
        self.field
            .read_with(&self.cx, |field, _| field.text().to_string())
    }

    fn selected(&mut self) -> String {
        self.field
            .read_with(&self.cx, |field, _| field.selected_text().to_owned())
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }
}

#[gpui::test]
fn keys_edit_the_text(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field);
    f.cx.simulate_input("new folder");
    assert_eq!(f.text(), "new folder");
    f.keys("ctrl-backspace");
    assert_eq!(f.text(), "new ");
    f.keys("home delete");
    assert_eq!(f.text(), "ew ");
    f.keys("ctrl-z ctrl-z");
    assert_eq!(f.text(), "new folder");
    f.keys("ctrl-y ctrl-y");
    assert_eq!(f.text(), "ew ");
    f.keys("ctrl-a");
    f.cx.simulate_input("x");
    assert_eq!(f.text(), "x");
}

#[gpui::test]
fn arrows_leave_a_selection_at_its_edge(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field.with_text("report.pdf"));
    f.field
        .update(&mut f.cx, |field, cx| field.select(0..6, cx));
    assert_eq!(f.selected(), "report");
    f.keys("left");
    f.cx.simulate_input("a");
    assert_eq!(f.text(), "areport.pdf");
    f.keys("shift-end");
    assert_eq!(f.selected(), "report.pdf");
    f.keys("right");
    f.cx.simulate_input("z");
    assert_eq!(f.text(), "areport.pdfz");
}

#[gpui::test]
fn the_clipboard_is_one_line(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field.with_text("one two"));
    f.keys("ctrl-a ctrl-x");
    assert_eq!(f.text(), "");
    f.keys("ctrl-v");
    assert_eq!(f.text(), "one two");

    f.cx.update(|_, cx| {
        let copied = "\"C:\\Users\"\r\n\r\nand more\r\n".to_owned();
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(copied));
    });
    f.keys("ctrl-a ctrl-v");
    assert_eq!(f.text(), "\"C:\\Users\" and more");
    // Pasting is one step.
    f.keys("ctrl-z");
    assert_eq!(f.text(), "one two");
}

#[gpui::test]
fn a_document_that_is_pasted_is_cut(cx: &mut TestAppContext) {
    let put = |f: &mut Fixture, text: String| {
        f.cx.update(|_, cx| {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        });
    };
    let mut f = fixture(cx, |field| field.with_text("one two"));
    put(
        &mut f,
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} plan\r\n".repeat(20_000),
    );
    f.keys("ctrl-a ctrl-v");
    let text = f.text();
    assert_eq!(utf16_len(&text), LONGEST);
    assert!(text.starts_with("\u{5e9}\u{5dc}\u{5d5}\u{5dd} plan \u{5e9}"));

    // It is full: another paste and a key do nothing, and nothing that is selected goes.
    f.keys("ctrl-v");
    f.cx.simulate_input("x");
    assert_eq!(f.text(), text);
    // Again over all of it is no longer either.
    f.keys("ctrl-a ctrl-v");
    assert_eq!(f.text(), text);
    f.keys("ctrl-z ctrl-z");
    assert_eq!(f.text(), "one two");

    // The longest path goes in whole.
    let path = format!("C:\\{}", "a".repeat(LONGEST - 3));
    put(&mut f, path.clone());
    f.keys("ctrl-a ctrl-v");
    assert_eq!(f.text(), path);
}

#[gpui::test]
fn a_document_that_is_pasted_into_a_name_is_cut_sooner(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| {
        field
            .look(FieldLook::Rename)
            .with_text("Pasted text.txt")
            .refusing(r#"\/:*?"<>|"#, "Not in a name")
    });
    f.field.update(&mut f.cx, |field, cx| field.select_name(cx));
    f.cx.update(|_, cx| {
        let copied = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{2713}\r\n".repeat(20_000);
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(copied));
    });
    f.keys("ctrl-v");
    let text = f.text();
    assert_eq!(utf16_len(&text), LONGEST_NAME);
    assert!(text.ends_with(".txt"), "what was not selected stays");
}

#[test]
fn text_is_cut_between_letters() {
    assert_eq!(beginning("report", 6), "report");
    assert_eq!(beginning("report", 2), "re");
    // Two units of UTF-16 each, and a letter with its accent.
    assert_eq!(beginning("\u{1f600}\u{1f600}", 3), "\u{1f600}");
    assert_eq!(beginning("ae\u{301}", 2), "a");
    assert_eq!(beginning("\u{5d0}\u{5d1}", 2), "\u{5d0}\u{5d1}");
    assert_eq!(beginning("a", 0), "");
}

#[gpui::test]
fn the_pointer_selects(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field.with_text("alpha beta gamma"));
    let bounds = f.cx.debug_bounds("field").expect("the field is drawn");
    let y = bounds.center().y;
    // The place of a letter depends on the font of this machine; the field knows it.
    let x = |f: &mut Fixture, index: usize| {
        f.field.read_with(&f.cx, |field, _| {
            let drawn = field.drawn.as_ref().expect("the text is drawn");
            drawn.bounds.left() + drawn.letters.caret(index)
        })
    };
    let none = Modifiers::none();
    let (from, to) = (x(&mut f, 6), x(&mut f, 10));
    f.cx.simulate_mouse_down(point(from, y), MouseButton::Left, none);
    f.cx.simulate_mouse_move(point(to, y), MouseButton::Left, none);
    assert_eq!(f.selected(), "beta");
    // The pointer is far below the field and to its right: everything to the end.
    f.cx.simulate_mouse_move(point(px(390.), px(190.)), MouseButton::Left, none);
    assert_eq!(f.selected(), "beta gamma");
    f.cx.simulate_mouse_up(point(px(390.), px(190.)), MouseButton::Left, none);
    f.cx.simulate_mouse_move(point(from, y), None, none);
    assert_eq!(f.selected(), "beta gamma", "the button is up");

    for (clicks, expected) in [(2, "alpha"), (3, "alpha beta gamma")] {
        f.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: point(bounds.left() + px(14.), y),
            modifiers: none,
            click_count: clicks,
            first_mouse: false,
        });
        assert_eq!(f.selected(), expected);
        f.cx.simulate_mouse_up(point(from, y), MouseButton::Left, none);
    }
}

#[gpui::test]
fn long_text_scrolls_to_the_caret(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| {
        field.with_text("a very long name that does not fit into the field at all.txt")
    });
    let caret = |f: &mut Fixture| {
        f.field.read_with(&f.cx, |field, _| {
            let drawn = field.drawn.as_ref().expect("the text is drawn");
            let x = drawn.letters.caret(field.buffer.caret()) - field.scroll;
            (field.scroll, x, drawn.bounds.size.width)
        })
    };
    let (scroll, x, width) = caret(&mut f);
    assert!(scroll > px(0.));
    assert!(x <= width);
    f.keys("home");
    let (scroll, x, _) = caret(&mut f);
    assert_eq!((scroll, x), (px(0.), px(0.)));
}

#[gpui::test]
fn a_long_placeholder_ends_in_dots(cx: &mut TestAppContext) {
    let hint = "Search דוח סיכום שנתי לקוחות 2026";
    let mut f = fixture(cx, move |field| field.placeholder(hint));
    let line = element::TextLine::new(f.field.clone());
    let mut drawn = |width: Pixels| {
        let (line, _) = f.cx.update(|window, cx| line.shape(width, window, cx));
        assert!(line.width() <= width);
        line.text.to_string()
    };
    assert_eq!(drawn(px(1000.)), format!("\u{200E}{hint}"));
    let short = drawn(px(150.));
    let name = short
        .strip_prefix("\u{200E}Search דוח")
        .expect("the first word");
    assert!(name.ends_with('…'), "{short}");
}

#[gpui::test]
fn a_password_stays_in_the_field(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field.password().with_text("hé\u{301}llo"));
    let shown = f.field.read_with(&f.cx, |field, _| field.shown());
    assert_eq!(shown.as_ref(), "•••••");
    f.cx.update(|_, cx| {
        let before = ClipboardItem::new_string("before".into());
        cx.write_clipboard(ClipboardKind::Standard, before);
    });
    f.keys("ctrl-a ctrl-x");
    assert_eq!(f.text(), "hé\u{301}llo", "cut would show it");
    let clipboard =
        f.cx.update(|_, cx| cx.read_clipboard(ClipboardKind::Standard));
    assert_eq!(
        clipboard.and_then(|item| item.text()).as_deref(),
        Some("before")
    );
    f.keys("ctrl-backspace");
    assert_eq!(f.text(), "");
}

#[gpui::test]
fn it_tells_what_the_person_did(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field);
    f.field
        .update(&mut f.cx, |field, cx| field.set_text("a", cx));
    assert_eq!(*f.events.borrow(), []);
    f.cx.simulate_input("b");
    assert_eq!(*f.events.borrow(), [TextFieldEvent::Changed]);
    f.keys("ctrl-z");
    assert_eq!(f.events.borrow().len(), 2);
    let other = f.other.clone();
    f.cx.update(|window, cx| window.focus(&other, cx));
    f.settle();
    assert_eq!(f.events.borrow().last(), Some(&TextFieldEvent::Blurred));
}

#[gpui::test]
fn the_caret_blinks_and_then_rests(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| field);
    f.keys("home");
    let interval = SystemLook::default().caret_blink.expect("it blinks");
    let on = |f: &mut Fixture| f.field.read_with(&f.cx, |field, _| field.caret_on);
    assert!(on(&mut f));
    f.cx.executor().advance_clock(interval);
    f.cx.run_until_parked();
    assert!(!on(&mut f));
    // A key shows it at once.
    f.keys("home");
    assert!(on(&mut f));
    for _ in 0..40 {
        f.cx.executor().advance_clock(interval);
        f.cx.run_until_parked();
    }
    assert!(on(&mut f), "it rests visible");
    assert!(
        !f.cx.executor().tick(),
        "nothing is left to do while nobody types"
    );
}

#[gpui::test]
fn the_menu_opens_at_the_caret_or_the_pointer(cx: &mut TestAppContext) {
    let places = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let places = places.clone();
        TextField::set_menu(cx, move |field, place, _, cx| {
            places
                .borrow_mut()
                .push((place.by_keyboard, field.read(cx).selected_text().to_owned()));
        });
    });
    let mut f = fixture(cx, |field| field.with_text("alpha"));
    f.keys("ctrl-a menu");
    let bounds = f.cx.debug_bounds("field").expect("the field is drawn");
    // Inside the selection a right click keeps it.
    let inside = point(bounds.left() + px(14.), bounds.center().y);
    f.cx.simulate_mouse_down(inside, MouseButton::Right, Modifiers::none());
    f.cx.run_until_parked();
    assert_eq!(
        *places.borrow(),
        [(true, "alpha".to_owned()), (false, "alpha".to_owned())]
    );
}

#[gpui::test]
fn a_new_name_starts_without_the_extension(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| {
        field.look(FieldLook::Rename).with_text("report.pdf")
    });
    f.field.update(&mut f.cx, |field, cx| field.select_name(cx));
    assert_eq!(f.selected(), "report");
    f.cx.simulate_input("invoice");
    assert_eq!(f.text(), "invoice.pdf");
    let mut seen = Vec::new();
    for _ in 0..4 {
        f.field
            .update(&mut f.cx, |field, cx| field.select_next_part(cx));
        seen.push(f.selected());
    }
    assert_eq!(seen, ["invoice", "pdf", "invoice.pdf", "invoice"]);
}

#[gpui::test]
fn letters_a_name_cannot_have_are_refused(cx: &mut TestAppContext) {
    let mut f = fixture(cx, |field| {
        field
            .look(FieldLook::Rename)
            .with_text("report.pdf")
            .refusing(r#"\/:*?"<>|"#, "Not in a name")
    });
    f.field.update(&mut f.cx, |field, cx| field.select_name(cx));
    f.cx.simulate_input("?");
    assert_eq!(f.text(), "report.pdf");
    assert_eq!(f.selected(), "report", "the key did nothing");
    f.settle();
    let field = f.cx.debug_bounds("field").expect("the field is drawn");
    let note = f.cx.debug_bounds("field.error").expect("it says why");
    assert!(note.top() >= field.bottom());
    assert_eq!(*f.events.borrow(), []);

    f.cx.simulate_input("a");
    f.settle();
    assert_eq!(f.text(), "a.pdf");
    assert!(f.cx.debug_bounds("field.error").is_none());

    // What is left of a paste goes in.
    f.cx.update(|_, cx| {
        let copied = ClipboardItem::new_string("b:c".into());
        cx.write_clipboard(ClipboardKind::Standard, copied);
    });
    f.keys("ctrl-v");
    assert_eq!(f.text(), "abc.pdf");
    assert!(f.cx.debug_bounds("field.error").is_some());
    f.keys("left");
    assert!(f.cx.debug_bounds("field.error").is_none());
}
