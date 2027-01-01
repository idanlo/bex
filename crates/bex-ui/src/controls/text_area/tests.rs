use std::{cell::RefCell, rc::Rc};

use gpui::{AppContext as _, Entity, KeyBinding, Modifiers, TestAppContext, VisualTestContext};

use super::*;
use crate::{Theme, ThemeChoice};

// --- The text alone ---

fn narrow(width: f32) -> Breaks {
    Breaks::new(width, true, |_| 1.)
}

fn rows(document: &TextDocument) -> Vec<&str> {
    (0..document.row_count())
        .map(|row| &document.text()[document.row(row).0])
        .collect()
}

fn document(text: &str, breaks: &mut Breaks) -> TextDocument {
    let mut document = TextDocument::new(text.to_owned());
    document.break_all(breaks);
    document
}

fn type_text(document: &mut TextDocument, text: &str, breaks: &mut Breaks) {
    for letter in text.chars() {
        let selection = document.selection();
        document.replace(
            selection,
            letter.encode_utf8(&mut [0; 4]),
            Edit::Type,
            breaks,
        );
    }
}

#[test]
fn a_new_line_ends_as_its_neighbours_do() {
    let mut breaks = narrow(100.);
    for (text, at, expected) in [
        ("a\nb\n", 1, "a\n\nb\n"),
        ("a\r\nb", 1, "a\r\n\r\nb"),
        // The last line has no end of its own.
        ("a\r\nb", 4, "a\r\nb\r\n"),
        ("a\nb", 3, "a\nb\n"),
        ("a\rb", 3, "a\rb\r"),
        // Mixed: each as where it is.
        ("a\nb\r\nc", 1, "a\n\nb\r\nc"),
        ("a\nb\r\nc", 3, "a\nb\r\n\r\nc"),
        ("", 0, "\r\n"),
    ] {
        let mut document = document(text, &mut breaks);
        document.replace(at..at, "\n", Edit::Whole, &mut breaks);
        assert_eq!(document.text(), expected, "{text:?} at {at}");
    }
}

#[test]
fn pasted_lines_end_as_the_others_do() {
    let mut breaks = narrow(100.);
    let mut document = document("a\nb\n", &mut breaks);
    document.replace(1..1, "1\r\n2\r3\n", Edit::Whole, &mut breaks);
    assert_eq!(document.text(), "a1\n2\n3\n\nb\n");
    assert_eq!(rows(&document), ["a1", "2", "3", "", "b", ""]);
}

#[test]
fn a_line_end_is_one_step_for_the_caret() {
    let mut breaks = narrow(100.);
    let mut document = document("ab\r\ncd", &mut breaks);
    assert_eq!(document.next(2), 4);
    assert_eq!(document.previous(4), 2);
    document.move_to(3, false);
    assert_eq!(document.caret(), 2, "never between the two");
    // Backspace at the start of a line.
    let range = document.previous(4)..4;
    document.replace(range, "", Edit::DeleteBack, &mut breaks);
    assert_eq!(document.text(), "abcd");
    assert_eq!(rows(&document), ["abcd"]);
}

#[test]
fn undo_goes_back_to_what_was_there_and_says_so() {
    let mut breaks = narrow(100.);
    let mut document = document("one two\r\n", &mut breaks);
    assert!(!document.is_changed());
    document.move_to(3, false);
    type_text(&mut document, "s and", &mut breaks);
    assert_eq!(document.text(), "ones and two\r\n");
    assert!(document.is_changed());
    assert!(document.undo(&mut breaks));
    assert_eq!(document.text(), "ones  two\r\n");
    assert!(document.undo(&mut breaks));
    assert_eq!(document.text(), "one two\r\n");
    assert!(!document.is_changed());
    assert!(!document.undo(&mut breaks));
    assert!(document.redo(&mut breaks));
    assert!(document.is_changed());
    assert!(document.redo(&mut breaks));
    assert_eq!(document.text(), "ones and two\r\n");
    assert_eq!(document.caret(), 8);
    assert!(!document.redo(&mut breaks));
}

#[test]
fn held_backspace_is_taken_back_at_once() {
    let mut breaks = narrow(100.);
    let mut document = document("a\nbcd", &mut breaks);
    document.move_to(5, false);
    for _ in 0..4 {
        let caret = document.caret();
        let range = document.previous(caret)..caret;
        document.replace(range, "", Edit::DeleteBack, &mut breaks);
    }
    assert_eq!(document.text(), "a");
    document.undo(&mut breaks);
    assert_eq!(document.text(), "a\nbcd");
    assert_eq!(document.caret(), 5);
    assert!(!document.is_changed());
}

/// What is forgotten for want of room can't be taken back, so the text stays a changed one.
#[test]
fn the_undo_list_has_an_end() {
    let mut breaks = narrow(1e9);
    let mut document = document("", &mut breaks);
    let long = "x".repeat(3 << 20);
    for _ in 0..5 {
        let end = document.text().len();
        document.replace(end..end, &long, Edit::Whole, &mut breaks);
    }
    let mut steps = 0;
    while document.undo(&mut breaks) {
        steps += 1;
    }
    assert_eq!(steps, 2);
    assert!(document.is_changed());
    assert!(document.redo(&mut breaks));
    assert_eq!(document.text().len(), 4 * long.len());
}

#[test]
fn a_text_that_is_too_long_is_refused() {
    let mut breaks = narrow(1e9);
    let mut document = document("abc", &mut breaks);
    let long = "x".repeat(document::LONGEST);
    assert_eq!(
        document.replace(0..0, &long, Edit::Whole, &mut breaks),
        None
    );
    assert_eq!(document.text(), "abc");
}

#[test]
fn a_composition_is_one_step() {
    let mut breaks = narrow(100.);
    let mut document = document("ab", &mut breaks);
    document.move_to(1, false);
    document.compose(1..1, "ni", 2..2, &mut breaks);
    assert_eq!(document.marked(), Some(1..3));
    document.compose(1..3, "に", 3..3, &mut breaks);
    let marked = document.marked().expect("still composing");
    document.replace(marked, "日", Edit::Type, &mut breaks);
    assert_eq!(document.text(), "a日b");
    assert_eq!(document.marked(), None);
    document.undo(&mut breaks);
    assert_eq!(document.text(), "ab");
    assert!(!document.is_changed());
}

#[test]
fn lines_break_behind_words() {
    let mut breaks = narrow(8.);
    let at = |text: &str, breaks: &mut Breaks| {
        rows(&document(text, breaks))
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(at("one two three", &mut breaks), ["one two ", "three"]);
    assert_eq!(at("one twos  three", &mut breaks), ["one twos  ", "three"]);
    assert_eq!(at("abcdefghijk", &mut breaks), ["abcdefgh", "ijk"]);
    assert_eq!(at("12345678", &mut breaks), ["12345678"]);
    assert_eq!(at("\t\t\tx", &mut breaks), ["\t\t\t", "x"]);
    assert_eq!(at("a\r\n\r\nb", &mut breaks), ["a", "", "b"]);
    let long = " ".repeat(200);
    assert!(rows(&document(&long, &mut breaks)).len() > 1);
}

/// A caret at the end of a row that goes on is not at the start of the next one.
#[test]
fn a_broken_line_has_two_places_at_its_break() {
    let mut breaks = narrow(4.);
    let mut document = document("abcdef", &mut breaks);
    document.move_to(4, false);
    assert_eq!(document.caret_row(), 1);
    document.stay_at_row_end();
    assert_eq!(document.caret_row(), 0);
}

/// A small generator, so that a failure comes again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

/// The rows after an edit are found from a few around it. They have to be what they would be for a new text, and undoing
/// everything has to give the first one back.
#[test]
fn rows_after_an_edit_are_those_of_a_new_text() {
    const PARTS: [&str; 16] = [
        "a",
        "word ",
        "  ",
        "\n",
        "\r\n",
        "\t",
        "שלום ",
        "日本",
        "。",
        "-",
        "\r",
        "e\u{301}",
        "👩‍👩‍👧",
        "longerword",
        "\u{1}",
        "",
    ];
    for seed in 1..400u64 {
        let mut dice = Dice(seed * 7919);
        let text = |dice: &mut Dice, most: usize| -> String {
            (0..dice.roll(most))
                .map(|_| PARTS[dice.roll(PARTS.len())])
                .collect()
        };
        let wrap = seed % 3 != 0;
        let width = 3. + dice.roll(20) as f32;
        let mut breaks = Breaks::new(
            width,
            wrap,
            |letter| if letter < '\u{2E80}' { 1. } else { 2. },
        );
        let first = text(&mut dice, 60);
        let mut document = document(&first, &mut breaks);
        for _ in 0..12 {
            let len = document.text().len();
            let (a, b) = (dice.roll(len + 1), dice.roll(len + 1));
            let b = if dice.roll(3) == 0 { b } else { a };
            let new = text(&mut dice, 5);
            match dice.roll(6) {
                0 => _ = document.undo(&mut breaks),
                1 => _ = document.redo(&mut breaks),
                _ => {
                    document.replace(a.min(b)..a.max(b), &new, Edit::Type, &mut breaks);
                }
            }
            let mut fresh = TextDocument::new(document.text().to_owned());
            // Which byte ends a line was decided by the first text.
            if fresh.end != document.end {
                break;
            }
            fresh.break_all(&mut breaks);
            assert_eq!(rows(&document), rows(&fresh), "seed {seed}, width {width}");
            assert_eq!(document.lines(), fresh.lines(), "seed {seed}");
            assert!(document.text().is_char_boundary(document.caret()));
        }
        while document.undo(&mut breaks) {}
        assert_eq!(document.text(), first, "seed {seed}");
        assert!(!document.is_changed());
    }
}

#[test]
fn input_methods_count_in_other_units() {
    let text = "aש日👩\r\n".repeat(3_000);
    let document = TextDocument::new(text.clone());
    let (mut units, mut next) = (0, 0);
    for (at, letter) in text.char_indices() {
        if at >= next {
            assert_eq!(document.to_utf16(at), units);
            assert_eq!(document.of_utf16(units), at);
            next = at + 97;
        }
        units += letter.len_utf16();
    }
    assert_eq!(document.to_utf16(text.len()), units);
    assert_eq!(document.of_utf16(usize::MAX), text.len());
}

#[test]
fn what_is_drawn_and_what_is_there() {
    use row::Shown;
    let shown = Shown::new("a\tb\u{1}c", 0..5);
    assert_eq!(shown.text, "a   b\u{2401}c");
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(|at| shown.of(at)),
        [0, 1, 4, 5, 8, 9]
    );
    assert_eq!(
        [0, 1, 2, 3, 4, 5, 8, 9].map(|at| shown.back(at)),
        [0, 1, 1, 2, 2, 3, 4, 5]
    );
    // A row in the middle of a Hebrew line that has no Hebrew itself.
    let line = "שלום 12 שלום";
    let shown = Shown::new(line, 9..11);
    assert!(shown.rtl);
    assert_eq!(shown.text, "\u{200F}12");
    assert_eq!(&shown.text[shown.part()], "12");
    assert!(!Shown::new("abc שלום", 0..4).rtl);
}

// --- The control ---

struct Host {
    area: Entity<TextArea>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.area.clone())
    }
}

struct Fixture {
    area: Entity<TextArea>,
    events: Rc<RefCell<Vec<TextAreaEvent>>>,
    cx: VisualTestContext,
}

fn fixture(cx: &mut TestAppContext, text: &str, wraps: bool) -> Fixture {
    use CaretStep as C;
    use LineStep as L;
    cx.update(|cx| {
        Theme::init(ThemeChoice::Light, cx);
        let text = |keys: &'static str, action| KeyBinding::new(keys, action, Some("TextField"));
        let lines = |keys: &'static str, action| KeyBinding::new(keys, action, Some("TextArea"));
        cx.bind_keys([
            text("left", EditText::Move(C::Left)),
            text("right", EditText::Move(C::Right)),
            text("home", EditText::Move(C::Start)),
            text("ctrl-end", EditText::Move(C::End)),
            text("backspace", EditText::Erase(C::Left)),
            text("ctrl-a", EditText::SelectAll),
            text("ctrl-c", EditText::Copy),
            text("ctrl-x", EditText::Cut),
            text("ctrl-v", EditText::Paste),
            text("ctrl-z", EditText::Undo),
        ]);
        cx.bind_keys([
            lines("up", EditLines::Move(L::Up)),
            lines("down", EditLines::Move(L::Down)),
            lines("shift-down", EditLines::Select(L::Down)),
            lines("pageup", EditLines::Move(L::PageUp)),
            lines("pagedown", EditLines::Move(L::PageDown)),
            lines("home", EditLines::Move(L::LineStart)),
            lines("end", EditLines::Move(L::LineEnd)),
            lines("enter", EditLines::NewLine),
            lines("tab", EditLines::Tab),
        ]);
    });
    let document = TextDocument::new(text.to_owned());
    let window = cx.add_window(|window, cx| Host {
        area: cx.new(|cx| TextArea::new("text", "Text", document, wraps, window, cx)),
    });
    let area = window.update(cx, |host, _, _| host.area.clone()).unwrap();
    let events = Rc::new(RefCell::new(Vec::new()));
    cx.update(|cx| {
        let events = events.clone();
        cx.subscribe(&area, move |_, event, _| events.borrow_mut().push(*event))
            .detach();
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(300.), px(200.)));
    cx.update(|window, cx| {
        window.activate_window();
        window.focus(&area.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    Fixture { area, events, cx }
}

impl Fixture {
    fn text(&mut self) -> String {
        self.area
            .read_with(&self.cx, |area, _| area.text().to_owned())
    }

    fn caret(&mut self) -> usize {
        self.area
            .read_with(&self.cx, |area, _| area.document.caret())
    }

    fn keys(&mut self, keys: &str) -> &mut Self {
        self.cx.simulate_keystrokes(keys);
        self
    }

    /// Where the caret before this byte is drawn, in the middle of its row.
    fn place(&mut self, offset: usize) -> Point<Pixels> {
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.area.read_with(&self.cx, |area, _| {
            let row = area.document.row_of(offset);
            let origin = area.origin(row).expect("on the screen");
            let drawn = area.drawn.iter().find(|drawn| drawn.row == row).unwrap();
            origin + point(drawn.left + drawn.caret(offset), area.rows.height / 2.)
        })
    }
}

#[gpui::test]
fn keys_write_and_move_between_lines(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "one\r\n\r\nthree\r\n", false);
    f.keys("end a b enter c");
    assert_eq!(f.text(), "oneab\r\nc\r\n\r\nthree\r\n");
    assert_eq!(*f.events.borrow(), [TextAreaEvent::Changed], "told once");
    // The column comes back after a row that is shorter.
    f.keys("up end down down down");
    assert_eq!(f.caret(), f.text().find("three").unwrap() + 5);
    f.keys("home tab");
    assert!(f.text().contains("\tthree"));
    for _ in 0..10 {
        f.keys("ctrl-z");
    }
    assert_eq!(f.text(), "one\r\n\r\nthree\r\n");
    assert_eq!(
        *f.events.borrow(),
        [TextAreaEvent::Changed, TextAreaEvent::Changed]
    );
}

#[gpui::test]
fn the_clipboard_has_the_line_ends_of_windows(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "one\ntwo\n", false);
    f.keys("ctrl-a ctrl-c");
    let copied =
        f.cx.update(|_, cx| cx.read_clipboard(ClipboardKind::Standard));
    assert_eq!(copied.unwrap().text().as_deref(), Some("one\r\ntwo\r\n"));
    f.keys("ctrl-end ctrl-v");
    f.cx.run_until_parked();
    assert_eq!(f.text(), "one\ntwo\none\ntwo\n");
}

#[gpui::test]
fn nothing_is_written_while_it_is_read_only(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "one\n", false);
    f.area
        .update(&mut f.cx, |area, cx| area.set_read_only(true, cx));
    f.keys("a enter backspace ctrl-a ctrl-x ctrl-v");
    f.cx.run_until_parked();
    assert_eq!(f.text(), "one\n");
}

#[gpui::test]
fn the_caret_stays_on_the_screen(cx: &mut TestAppContext) {
    let text: String = (0..30_000).map(|line| format!("line {line}\n")).collect();
    let mut f = fixture(cx, &text, false);
    f.keys("ctrl-end x");
    f.place(text.len());
    assert!(f.area.read_with(&f.cx, |area, _| area.drawn.len() < 20));
    f.keys("pageup pageup");
    let caret = f.caret();
    f.place(caret);
    f.area.update(&mut f.cx, |area, _| area.begin_at(0, 0, 0.));
    f.keys("end");
    f.place(6);
}

#[gpui::test]
fn it_begins_where_the_preview_was(cx: &mut TestAppContext) {
    let text: String = (0..500).map(|line| format!("line {line}\n")).collect();
    cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
    let window = cx.add_window(|window, cx| Host {
        area: cx.new(|cx| {
            let document = TextDocument::new(text);
            let mut area = TextArea::new("text", "Text", document, false, window, cx);
            area.begin_at(200, 0, 0.5);
            area
        }),
    });
    let area = window.update(cx, |host, _, _| host.area.clone()).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(300.), px(200.)));
    cx.run_until_parked();
    let top = area.update(&mut cx, |area, _| area.top());
    assert_eq!((top.0, top.1), (200, 0));
    assert!((top.2 - 0.5).abs() < 0.01);
}

#[gpui::test]
fn the_pointer_selects(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "one two\nthree four\n", false);
    let (from, to) = (f.place(4), f.place(13));
    let none = Modifiers::default();
    f.cx.simulate_mouse_down(from, MouseButton::Left, none);
    f.cx.simulate_mouse_move(to, MouseButton::Left, none);
    f.cx.simulate_mouse_up(to, MouseButton::Left, none);
    let selected = f.area.read_with(&f.cx, |area, _| area.document.selection());
    assert_eq!(selected, 4..13);
    f.keys("x");
    assert_eq!(f.text(), "one x four\n");
}

/// Hebrew begins at the right, and left and right go the way of the text as in every field of Bex.
#[gpui::test]
fn hebrew_is_at_the_right(cx: &mut TestAppContext) {
    let mut f = fixture(cx, "שלום\nabc\n", false);
    let (hebrew, latin) = (f.place(0), f.place(9));
    assert!(hebrew.x > px(200.), "{hebrew:?}");
    assert!(latin.x < px(50.));
    f.keys("end א");
    assert_eq!(f.text(), "שלוםא\nabc\n");
}

#[gpui::test]
fn a_very_long_line_goes_on_in_the_next_row(cx: &mut TestAppContext) {
    let mut f = fixture(cx, &"word ".repeat(40_000), false);
    let rows = f.area.read_with(&f.cx, |area, _| area.document.row_count());
    assert!(rows > 500, "{rows}");
    f.keys("end");
    let row = f.area.read_with(&f.cx, |area, _| area.document.caret_row());
    assert_eq!(row, 0);
    f.keys("down end x");
    f.cx.run_until_parked();
    let wide = f.area.read_with(&f.cx, |area, _| area.widest);
    let window = f.cx.update(|window, _| window.viewport_size().width);
    assert!(wide < window, "{wide:?} in {window:?}");
}
