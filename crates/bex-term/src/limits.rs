//! Keeps a program from filling the memory with things that take no room on the screen.
//!
//! What is on the screen and in the history is bounded by their size. Not so what hangs on a cell, and the title.
//! `alacritty_terminal` takes any amount of both.

use alacritty_terminal::{
    Term,
    event::EventListener,
    index::Column,
    term::cell::Flags,
    vte::ansi::{
        Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
        KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, PrivateMode, Rgb,
        ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode, cursor_icon::CursorIcon,
    },
};
use unicode_width::UnicodeWidthChar;

/// More marks than this on one letter are left out. Hebrew with vowels and accents has up to four, and the flag of
/// Scotland, the longest there is, six.
pub(crate) const MAX_MARKS: usize = 8;
/// Letters of a title that are kept. A tab shows about thirty.
pub(crate) const MAX_TITLE: usize = 256;

/// On a space in the last column that was written, and not left over or erased. See [`Lines`](crate::text::Lines).
/// `alacritty_terminal` has no use for this bit.
pub(crate) const WRITTEN: Flags = Flags::from_bits_retain(1 << 15);

/// The emulator, as the parser gets to see it.
pub(crate) struct Limited<'a, T>(pub &'a mut Term<T>);

impl<T> Limited<'_, T> {
    /// Whether the letter that the next mark belongs to has enough of them.
    fn is_full(&self) -> bool {
        let grid = self.0.grid();
        let cursor = &grid.cursor;
        let row = &grid[cursor.point.line];
        // As `Term::input` finds the cell.
        let mut column = cursor.point.column.0;
        if !cursor.input_needs_wrap {
            column = column.saturating_sub(1);
        }
        if row[Column(column)].flags.contains(Flags::WIDE_CHAR_SPACER) {
            column = column.saturating_sub(1);
        }
        let marks = row[Column(column)].zerowidth();
        marks.is_some_and(|marks| marks.len() >= MAX_MARKS)
    }
}

/// Everything goes on to the emulator as it is. A method that is missing here would be ignored without a word: the
/// test below has a sequence for each.
macro_rules! forward {
    ($(fn $name:ident($($argument:ident: $kind:ty),*);)*) => {
        $(
            #[inline]
            fn $name(&mut self, $($argument: $kind),*) {
                Handler::$name(self.0, $($argument),*)
            }
        )*
    };
}

impl<T: EventListener> Handler for Limited<'_, T> {
    #[inline]
    fn input(&mut self, char: char) {
        // There are no marks before U+0300.
        if char >= '\u{300}' && self.is_full() && char.width() == Some(0) {
            return;
        }
        self.0.input(char);
        if char == ' ' {
            let grid = self.0.grid_mut();
            if grid.cursor.input_needs_wrap {
                let place = grid.cursor.point;
                grid[place].flags.insert(WRITTEN);
            }
        }
    }

    fn set_title(&mut self, title: Option<String>) {
        let title = title.map(|mut title| {
            if let Some((end, _)) = title.char_indices().nth(MAX_TITLE) {
                title.truncate(end);
                title.shrink_to_fit();
            }
            title
        });
        self.0.set_title(title);
    }

    /// Of what the parser makes of `ESC[21m`, "not bold", only Linux' own console agrees. For Windows and everybody else
    /// it is two lines under the text, and "not bold" is 22.
    #[inline]
    fn terminal_attribute(&mut self, attribute: Attr) {
        self.0.terminal_attribute(match attribute {
            Attr::CancelBold => Attr::DoubleUnderline,
            attribute => attribute,
        });
    }

    forward! {
        fn set_cursor_style(style: Option<CursorStyle>);
        fn set_cursor_shape(shape: CursorShape);
        fn goto(line: i32, column: usize);
        fn goto_line(line: i32);
        fn goto_col(column: usize);
        fn insert_blank(count: usize);
        fn move_up(count: usize);
        fn move_down(count: usize);
        fn identify_terminal(intermediate: Option<char>);
        fn device_status(what: usize);
        fn move_forward(count: usize);
        fn move_backward(count: usize);
        fn move_down_and_cr(count: usize);
        fn move_up_and_cr(count: usize);
        fn put_tab(count: u16);
        fn backspace();
        fn carriage_return();
        fn linefeed();
        fn bell();
        fn substitute();
        fn newline();
        fn set_horizontal_tabstop();
        fn scroll_up(count: usize);
        fn scroll_down(count: usize);
        fn insert_blank_lines(count: usize);
        fn delete_lines(count: usize);
        fn erase_chars(count: usize);
        fn delete_chars(count: usize);
        fn move_backward_tabs(count: u16);
        fn move_forward_tabs(count: u16);
        fn save_cursor_position();
        fn restore_cursor_position();
        fn clear_line(mode: LineClearMode);
        fn clear_screen(mode: ClearMode);
        fn clear_tabs(mode: TabulationClearMode);
        fn set_tabs(interval: u16);
        fn reset_state();
        fn reverse_index();
        fn set_mode(mode: Mode);
        fn unset_mode(mode: Mode);
        fn report_mode(mode: Mode);
        fn set_private_mode(mode: PrivateMode);
        fn unset_private_mode(mode: PrivateMode);
        fn report_private_mode(mode: PrivateMode);
        fn set_scrolling_region(top: usize, bottom: Option<usize>);
        fn set_keypad_application_mode();
        fn unset_keypad_application_mode();
        fn set_active_charset(index: CharsetIndex);
        fn configure_charset(index: CharsetIndex, charset: StandardCharset);
        fn set_color(index: usize, color: Rgb);
        fn dynamic_color_sequence(prefix: String, index: usize, terminator: &str);
        fn reset_color(index: usize);
        fn clipboard_store(clipboard: u8, base64: &[u8]);
        fn clipboard_load(clipboard: u8, terminator: &str);
        fn decaln();
        fn push_title();
        fn pop_title();
        fn text_area_size_pixels();
        fn text_area_size_chars();
        fn set_hyperlink(link: Option<Hyperlink>);
        fn set_mouse_cursor_icon(icon: CursorIcon);
        fn report_keyboard_mode();
        fn push_keyboard_mode(mode: KeyboardModes);
        fn pop_keyboard_modes(count: u16);
        fn set_keyboard_mode(mode: KeyboardModes, behavior: KeyboardModesApplyBehavior);
        fn set_modify_other_keys(mode: ModifyOtherKeys);
        fn report_modify_other_keys();
        fn set_scp(direction: ScpCharPath, update: ScpUpdateMode);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alacritty_terminal::{
        event::Event,
        grid::Dimensions,
        index::{Line, Point},
        term::Config,
        vte::ansi::{Processor, StdSyncHandler},
    };
    use parking_lot::Mutex;

    use super::*;
    use crate::emulator::Size;

    type Parser = Processor<StdSyncHandler>;

    /// Writes down what it is told.
    #[derive(Clone, Default)]
    struct Told(Arc<Mutex<Vec<String>>>);

    impl EventListener for Told {
        fn send_event(&self, event: Event) {
            self.0.lock().push(format!("{event:?}"));
        }
    }

    fn new() -> (Term<Told>, Told) {
        let told = Told::default();
        let config = Config {
            kitty_keyboard: true,
            ..Config::default()
        };
        (Term::new(config, &Size::new(12, 5), told.clone()), told)
    }

    /// Everything there is to see of a terminal.
    fn state(term: &Term<Told>, told: &Told) -> String {
        let grid = term.grid();
        let lines = term.topmost_line().0..term.screen_lines() as i32;
        let cells: Vec<_> = lines.map(|line| &grid[Line(line)][..]).collect();
        let colors: Vec<_> = (0..269).map(|index| term.colors()[index]).collect();
        let (cursor, style) = (&grid.cursor, term.cursor_style());
        format!(
            "{cells:?} {cursor:?} {style:?} {:?} {colors:?} {:?}",
            term.mode(),
            told.0.lock()
        )
    }

    /// One sequence for each method, on a screen where it makes a difference.
    #[test]
    fn everything_else_goes_through() {
        let mut no_difference = Vec::new();
        for sequence in [
            "\x1b]0;title\x07",
            "\x1b[4 q",
            "\x1b]50;CursorShape=1\x07",
            "\x1b[2;3Hx",
            "\x1b[4dx",
            "\x1b[7Gx",
            "\r\x1b[2@",
            "\x1b[2Ax",
            "\x1b[1;1H\x1b[2Bx",
            "\x1b[c",
            "\x1b[>c",
            "\x1b[6n",
            "\x1b[1;1H\x1b[2Cx",
            "\x1b[2Dx",
            "\x1b[1;5H\x1b[2Ex",
            "\x1b[2Fx",
            "\r\tx",
            "\x08y",
            "\rx",
            "\nx",
            "\x07",
            "\x1ax",
            "\x1bEx",
            "\x1b[1;4H\x1bH\r\tx",
            "\x1b[2S",
            "\x1b[2T",
            "\x1b[2;1H\x1b[2L",
            "\x1b[2;1H\x1b[2M",
            "\x1b[2;1H\x1b[2X",
            "\x1b[2;1H\x1b[2P",
            "\x1b[1;10H\x1b[Zx",
            "\r\x1b[Ix",
            "\x1b7\x1b[1;1H\x1b8x",
            "\x1b[1K",
            "\x1b[1;2H\x1b[J",
            "\x1b[3g\r\tx",
            "\x1b[?5W\r\tx",
            "\x1bcx",
            "\x1b[1;1H\x1bMx",
            "\x1b[1;4:3;31;58;5;4mx",
            "\x1b[4h\x1b[2;1Hx",
            "\x1b[4h\x1b[4l\x1b[2;1Hx",
            "\x1b[4$p",
            "\x1b[?1049hx",
            "\x1b[?7lxxxxxxxxxxxxxxx",
            "\x1b[?25$p",
            "\x1b[2;3r\x1b[3;1H\n\nx",
            "\x1b=",
            "\x1b=\x1b>",
            "\x1b(0qqq",
            "\x1b)0\x0eqqq",
            "\x1b]4;3;#112233\x07",
            "\x1b]4;3;?\x07",
            "\x1b]4;3;#112233\x07\x1b]104;3\x07",
            "\x1b]52;c;aGk=\x07",
            "\x1b]52;c;?\x07",
            "\x1b#8",
            "\x1b]0;a\x07\x1b[22t\x1b]0;b\x07\x1b[23t",
            "\x1b[14t",
            "\x1b[18t",
            "\x1b]8;id=x;https://a.b\x07x\x1b]8;;\x07y",
            "\x1b]22;pointer\x07",
            "\x1b[?u",
            "\x1b[>1u\x1b[?u",
            "\x1b[>1u\x1b[<1u\x1b[?u",
            "\x1b[=3;1u\x1b[?u",
            "\x1b[>4;1m",
            "\x1b[?4m",
            "\x1b[1;1 k",
            "e\u{301}漢字\u{200d}",
        ] {
            let seen = |limited: bool, sequence: &str| {
                let ((mut term, told), mut parser) = (new(), Parser::new());
                let text = format!("one\r\ntwo three four\r\nfive\r\nsix{sequence}");
                match limited {
                    true => parser.advance(&mut Limited(&mut term), text.as_bytes()),
                    false => parser.advance(&mut term, text.as_bytes()),
                }
                state(&term, &told)
            };
            let right = seen(false, sequence);
            assert!(seen(true, sequence) == right, "{sequence:?}");
            if right == seen(false, "") {
                no_difference.push(sequence);
            }
        }
        assert_eq!(
            no_difference,
            [
                // These take back what the first half does.
                "\x1b=\x1b>",
                "\x1b]4;3;#112233\x07\x1b]104;3\x07",
                // For these `alacritty_terminal` does nothing.
                "\x1b]52;c;?\x07",
                "\x1b]22;pointer\x07",
                "\x1b[>4;1m",
                "\x1b[?4m",
                "\x1b[1;1 k"
            ]
        );
    }

    #[test]
    fn the_bit_for_written_spaces_is_free() {
        assert!(!Flags::all().intersects(WRITTEN));
    }

    #[test]
    fn two_lines_under_the_text() {
        let ((mut term, _), mut parser) = (new(), Parser::new());
        let text = b"\x1b[1;21ma\x1b[22mb\x1b[24mc";
        parser.advance(&mut Limited(&mut term), text);
        let flags = |column| term.grid()[Point::new(Line(0), Column(column))].flags;
        assert_eq!(flags(0), Flags::BOLD | Flags::DOUBLE_UNDERLINE);
        assert_eq!(flags(1), Flags::DOUBLE_UNDERLINE);
        assert_eq!(flags(2), Flags::empty());
    }

    #[test]
    fn marks_and_titles_end() {
        let ((mut term, _), mut parser) = (new(), Parser::new());
        let mut show = |text: &str| parser.advance(&mut Limited(&mut term), text.as_bytes());
        show("a");
        show(&"\u{301}".repeat(1000));
        // Coming back to a letter doesn't start again, nor does one in the last column or of two cells.
        for _ in 0..100 {
            show("\x1b[1;2H\u{302}\x1b[1;5Hx");
            show("\x1b[2;12Hy\u{302}\u{302}\x1b[2;12H");
            show("\x1b[3;1H漢\u{302}\u{302}\x1b[3;3H\u{302}");
        }
        let marks = |line, column: usize| {
            let cell = &term.grid()[Point::new(Line(line), Column(column))];
            cell.zerowidth().map_or(0, <[char]>::len)
        };
        assert_eq!(marks(0, 0), MAX_MARKS);
        assert!(marks(1, 11) <= MAX_MARKS && marks(2, 0) <= MAX_MARKS);
        let (mut term, told) = new();
        Limited(&mut term).set_title(Some("ש".repeat(100_000)));
        assert!(told.0.lock()[0].len() < 2 * MAX_TITLE + 20);
    }
}
