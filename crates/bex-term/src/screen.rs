//! What is on the screen, for drawing it. The UI owns a [`Screen`] and has the session bring it up to date.

use std::{ops::Range, sync::Arc};

use alacritty_terminal::{
    term::{
        cell::{self, Flags},
        color::Colors,
    },
    vte::ansi::CursorShape as Shape,
};
use bitflags::bitflags;

use crate::palette::{Palette, Rgb};

bitflags! {
    /// How a cell is drawn, and what it is.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Style: u16 {
        /// Bold.
        const BOLD = 1;
        /// Slanted.
        const ITALIC = 1 << 1;
        /// A line under the text.
        const UNDERLINE = 1 << 2;
        /// Two lines under the text.
        const DOUBLE_UNDERLINE = 1 << 3;
        /// A wavy line under the text.
        const CURLY_UNDERLINE = 1 << 4;
        /// Dots under the text.
        const DOTTED_UNDERLINE = 1 << 5;
        /// Dashes under the text.
        const DASHED_UNDERLINE = 1 << 6;
        /// A line through the text.
        const STRIKEOUT = 1 << 7;
        /// The character is two cells wide. The next cell is its [`WIDE_REST`](Self::WIDE_REST).
        const WIDE = 1 << 8;
        /// The second half of a wide character: background only.
        const WIDE_REST = 1 << 9;
        /// There is more to know about the cell: see [`Row::extra`].
        const EXTRA = 1 << 10;
        /// Any line under the text.
        const ANY_UNDERLINE = 0b111_1100;
    }
}

/// One cell. Colours are final: bold, dim, reversed and hidden text need nothing more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// The character. A space where there is nothing to draw.
    pub char: char,
    /// Colour of the text.
    pub text: Rgb,
    /// Colour behind it.
    pub background: Rgb,
    /// How it is drawn.
    pub style: Style,
}

/// The rare things about a cell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// Combining characters that belong to the cell's character. Shape both together, in the cell's place.
    pub combining: String,
    /// Colour of the underline, if it isn't that of the text.
    pub underline: Option<Rgb>,
    /// The program marked the cell as part of a link (OSC 8).
    pub link: Option<Arc<str>>,
}

/// One line on the screen.
#[derive(Clone, Debug, Default)]
pub struct Row {
    cells: Vec<Cell>,
    extras: Vec<(u16, Extra)>,
    wraps: bool,
    stamp: u64,
}

impl Row {
    /// Its cells, always as many as the screen has columns.
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Changes whenever the row looks different, and never otherwise. What was prepared for a row can be drawn again
    /// as long as this and the row's position are the same.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Whether the line continues in the next row because it was too long.
    pub fn wraps(&self) -> bool {
        self.wraps
    }

    /// More about a cell with [`Style::EXTRA`].
    pub fn extra(&self, column: usize) -> Option<&Extra> {
        let at = self
            .extras
            .binary_search_by_key(&column, |(at, _)| *at as usize)
            .ok()?;
        Some(&self.extras[at].1)
    }

    /// Stretches of cells with the same background, leaving out `usual`, which is already behind everything.
    pub fn backgrounds(&self, usual: Rgb) -> impl Iterator<Item = (Range<usize>, Rgb)> + '_ {
        let mut start = 0;
        self.cells
            .chunk_by(|a, b| a.background == b.background)
            .map(move |cells| {
                let range = start..start + cells.len();
                start = range.end;
                (range, cells[0].background)
            })
            .filter(move |(_, color)| *color != usual)
    }

    /// The text without spaces at the end.
    pub fn text(&self) -> String {
        let mut text = String::new();
        self.push_text(&mut text);
        text
    }

    fn push_text(&self, text: &mut String) {
        let start = text.len();
        for (column, cell) in self.cells.iter().enumerate() {
            if !cell.style.contains(Style::WIDE_REST) {
                text.push(cell.char);
            }
            if cell.style.contains(Style::EXTRA)
                && let Some(extra) = self.extra(column)
            {
                text.push_str(&extra.combining);
            }
        }
        let end = start + text[start..].trim_end_matches(' ').len();
        text.truncate(end);
    }

    /// Copies a line of the grid. Returns whether it looks different now.
    pub(crate) fn copy(
        &mut self,
        from: &[cell::Cell],
        palette: &Palette,
        changed: &Colors,
        scratch: &mut Row,
        stamp: u64,
    ) -> bool {
        scratch.cells.clear();
        scratch.extras.clear();
        scratch.wraps = from
            .last()
            .is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE));
        // Neighbours mostly share their colours.
        let mut last = None;
        for (column, cell) in from.iter().enumerate() {
            let key = (cell.fg, cell.bg, cell.flags & LOOKS);
            let (text, background) = match last {
                Some((same, colors)) if same == key => colors,
                _ => {
                    let colors = palette.of_cell(changed, cell);
                    last = Some((key, colors));
                    colors
                }
            };
            let mut style = style(cell.flags);
            if cell.extra.is_some() {
                let extra = Extra {
                    combining: cell.zerowidth().unwrap_or_default().iter().collect(),
                    underline: palette.of_underline(changed, cell),
                    link: cell.hyperlink().map(|link| link.uri().into()),
                };
                if extra != Extra::default() {
                    style |= Style::EXTRA;
                    scratch.extras.push((column as u16, extra));
                }
            }
            let char = match cell.c {
                _ if cell.flags.contains(Flags::HIDDEN) => ' ',
                char if char.is_control() => ' ',
                char => char,
            };
            scratch.cells.push(Cell {
                char,
                text,
                background,
                style,
            });
        }
        if self.stamp != 0
            && self.cells == scratch.cells
            && self.extras == scratch.extras
            && self.wraps == scratch.wraps
        {
            return false;
        }
        scratch.stamp = stamp;
        std::mem::swap(self, scratch);
        true
    }
}

/// The flags that change a cell's colours.
const LOOKS: Flags = Flags::BOLD.union(Flags::DIM).union(Flags::INVERSE);

fn style(flags: Flags) -> Style {
    if flags.is_empty() {
        return Style::empty();
    }
    let mut style = Style::empty();
    for (theirs, ours) in [
        (Flags::BOLD, Style::BOLD),
        (Flags::ITALIC, Style::ITALIC),
        (Flags::UNDERLINE, Style::UNDERLINE),
        (Flags::DOUBLE_UNDERLINE, Style::DOUBLE_UNDERLINE),
        (Flags::UNDERCURL, Style::CURLY_UNDERLINE),
        (Flags::DOTTED_UNDERLINE, Style::DOTTED_UNDERLINE),
        (Flags::DASHED_UNDERLINE, Style::DASHED_UNDERLINE),
        (Flags::STRIKEOUT, Style::STRIKEOUT),
        (Flags::WIDE_CHAR, Style::WIDE),
        (Flags::WIDE_CHAR_SPACER, Style::WIDE_REST),
    ] {
        style.set(ours, flags.intersects(theirs));
    }
    style
}

/// Form of the cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    /// The program didn't choose one. Bex's own is a thin bar (design-language.md, section 11).
    #[default]
    Default,
    /// The whole cell.
    Block,
    /// A thin line at the left edge.
    Bar,
    /// A line at the bottom.
    Underline,
}

/// The cursor, while it is in view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Row on the screen.
    pub row: usize,
    /// Column.
    pub column: usize,
    /// Its form.
    pub shape: CursorShape,
    /// The program asked for a blinking or a steady one. `None`: it didn't say.
    pub blinks: Option<bool>,
    /// It is on a character two cells wide.
    pub wide: bool,
}

impl CursorShape {
    pub(crate) fn from_theirs(shape: Shape) -> Option<Self> {
        match shape {
            Shape::Block => Some(Self::Block),
            Shape::Beam => Some(Self::Bar),
            Shape::Underline => Some(Self::Underline),
            // What we set as the default, so that it can be told from a program's choice.
            Shape::HollowBlock => Some(Self::Default),
            Shape::Hidden => None,
        }
    }
}

/// Where the view is in the history, for the scroll bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollPosition {
    /// Lines above the view.
    pub above: usize,
    /// Lines below it. 0: the newest line is in view, and new ones will be.
    pub below: usize,
}

bitflags! {
    /// What the program wants to know about keys and the mouse. For [`crate::keys`] and [`crate::mouse`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Modes: u16 {
        /// Arrow keys are sent in their application form.
        const APP_CURSOR = 1;
        /// Pasted text is sent between marks.
        const BRACKETED_PASTE = 1 << 1;
        /// Clicks and the wheel are sent to the program.
        const MOUSE_CLICKS = 1 << 2;
        /// So is dragging.
        const MOUSE_DRAG = 1 << 3;
        /// So is any movement.
        const MOUSE_MOVE = 1 << 4;
        /// Mouse positions are written as decimal numbers.
        const MOUSE_SGR = 1 << 5;
        /// Mouse positions are written as UTF-8.
        const MOUSE_UTF8 = 1 << 6;
        /// A full-screen program, such as `vim`: there is no history to scroll.
        const FULL_SCREEN = 1 << 7;
        /// In a full-screen program the wheel sends arrow keys.
        const WHEEL_SENDS_ARROWS = 1 << 8;
        /// The program wants to know when the terminal gets and loses the keyboard.
        const FOCUS = 1 << 9;
        /// Keys may be sent as Windows key events, which can say more than bytes.
        const WINDOWS_KEYS = 1 << 10;
        /// Any use of the mouse by the program.
        const ANY_MOUSE = 0b1_1100;
    }
}

/// Selected cells, in rows of the view. The ends can be outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selected {
    pub start: (i32, usize),
    pub end: (i32, usize),
    pub block: bool,
}

/// A copy of what is on the screen. It belongs to the UI, which draws from it without a lock.
///
/// Make one per view and keep it: [`Session::update`](crate::Session::update) copies only rows that changed. Cheap to
/// make, empty until the first update.
#[derive(Debug)]
pub struct Screen {
    pub(crate) id: u64,
    pub(crate) rows: Vec<Row>,
    pub(crate) columns: usize,
    pub(crate) cursor: Option<Cursor>,
    pub(crate) selected: Option<Selected>,
    pub(crate) matches: Vec<(usize, Range<usize>)>,
    pub(crate) scroll: ScrollPosition,
    pub(crate) modes: Modes,
    pub(crate) background: Rgb,
    pub(crate) cursor_color: Rgb,
    pub(crate) scratch: Row,
}

impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen {
    /// An empty screen.
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            rows: Vec::new(),
            columns: 0,
            cursor: None,
            selected: None,
            matches: Vec::new(),
            scroll: ScrollPosition::default(),
            modes: Modes::default(),
            background: Rgb::default(),
            cursor_color: Rgb::default(),
            scratch: Row::default(),
        }
    }

    /// The rows from top to bottom.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Cells in a row.
    pub fn columns(&self) -> usize {
        self.columns
    }

    /// The cursor. `None` while it is hidden or scrolled out of view.
    pub fn cursor(&self) -> Option<Cursor> {
        self.cursor
    }

    /// The selected columns of a row.
    pub fn selected(&self, row: usize) -> Option<Range<usize>> {
        let (all, row) = (self.selected?, row as i32);
        if row < all.start.0 || row > all.end.0 {
            return None;
        }
        let first = all.block || row == all.start.0;
        let last = all.block || row == all.end.0;
        let start = if first { all.start.1 } else { 0 };
        let end = if last { all.end.1 + 1 } else { self.columns };
        (start < end).then(|| start..end.min(self.columns))
    }

    /// Whether anything is selected, in view or not. Then Ctrl+C copies.
    pub fn has_selection(&self) -> bool {
        self.selected.is_some()
    }

    /// Where the searched text is in a row. The current match is also the selection.
    pub fn matches(&self, row: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let first = self.matches.partition_point(|(at, _)| *at < row);
        self.matches[first..]
            .iter()
            .take_while(move |(at, _)| *at == row)
            .map(|(_, range)| range.clone())
    }

    /// Where the view is in the history.
    pub fn scroll(&self) -> ScrollPosition {
        self.scroll
    }

    /// What the program wants of keys and the mouse.
    pub fn modes(&self) -> Modes {
        self.modes
    }

    /// The colour behind everything. Programs can change it.
    pub fn background(&self) -> Rgb {
        self.background
    }

    /// The cursor's colour. Programs can change it.
    pub fn cursor_color(&self) -> Rgb {
        self.cursor_color
    }

    /// The visible lines as text, for screen readers and tests. Lines that wrap are still separate.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (at, row) in self.rows.iter().enumerate() {
            if at > 0 {
                text.push('\n');
            }
            row.push_text(&mut text);
        }
        text.truncate(text.trim_end_matches('\n').len());
        text
    }
}
