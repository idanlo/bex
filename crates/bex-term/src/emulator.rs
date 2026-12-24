//! The terminal itself: bytes in, a grid out. Knows nothing of processes and threads.

use std::{ops::Range, sync::Arc, time::Instant};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::{self, Dimensions},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionRange, SelectionType},
    term::{Config, TermDamage, TermMode, cell::Flags},
    vte::ansi::{ClearMode, CursorShape as Shape, CursorStyle, Handler, Processor},
};
use parking_lot::Mutex;

use crate::{
    find::{Direction, Found, Query},
    limits::Limited,
    links::{self, Link},
    osc::{Mark, Piece, REST, Tap},
    palette::{Palette, Rgb},
    screen::{Cursor, CursorShape, Modes, Row, Screen, ScrollPosition, Selected},
    text::{self, Lines, start_of, wraps},
};

/// Size of a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    /// Cells in a row.
    pub columns: u16,
    /// Rows.
    pub rows: u16,
    /// Width and height of a cell in device pixels. A few programs ask, to draw pictures. 0 if unknown.
    pub cell: (u16, u16),
}

impl Size {
    /// A size in cells.
    pub fn new(columns: u16, rows: u16) -> Self {
        let cell = (0, 0);
        Self {
            columns,
            rows,
            cell,
        }
    }

    /// Wide characters need two columns, and Windows counts with 16 bits and a sign.
    pub(crate) fn clamped(self) -> Self {
        Self {
            columns: self.columns.clamp(2, i16::MAX as u16),
            rows: self.rows.clamp(1, i16::MAX as u16),
            cell: self.cell,
        }
    }

    pub(crate) fn window(self) -> WindowSize {
        WindowSize {
            num_cols: self.columns,
            num_lines: self.rows,
            cell_width: self.cell.0,
            cell_height: self.cell.1,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.columns as usize
    }
}

/// Moves the view through the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    /// So many lines back.
    Up(usize),
    /// So many lines forward.
    Down(usize),
    /// A screen back.
    PageUp,
    /// A screen forward.
    PageDown,
    /// To the oldest line.
    Top,
    /// To the newest line, where new output shows.
    Bottom,
    /// So that this many lines are above the view, as in [`ScrollPosition::above`]. For dragging the scroll bar.
    Above(usize),
}

/// What a drag of the mouse selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
    /// Characters. For a click and drag.
    Text,
    /// Whole words. For a double-click.
    Words,
    /// Whole lines. For a triple-click.
    Lines,
    /// A rectangle. For Alt and drag.
    Block,
}

/// A place in the view, as the mouse gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    /// Row. Rows above and below the view are fine while dragging.
    pub row: isize,
    /// Column.
    pub column: usize,
    /// The pointer is over the right half of the cell. A selection that starts there leaves the cell out.
    pub right_half: bool,
}

/// What came out of a piece of output, besides a changed screen.
#[derive(Debug, Default)]
pub(crate) struct Effects {
    /// Answers to the program's questions.
    pub replies: Vec<u8>,
    /// A new title, or back to none.
    pub title: Option<Option<String>>,
    pub bell: bool,
    pub marks: Vec<Mark>,
    /// The screen looks different.
    pub drawn: bool,
}

impl Effects {
    /// Anything that isn't on the screen and not an answer.
    pub fn has_news(&self) -> bool {
        self.title.is_some() || self.bell || !self.marks.is_empty()
    }
}

/// Collects what the emulator reports while it reads.
#[derive(Clone, Default)]
struct Outbox(Arc<Mutex<Vec<Event>>>);

impl EventListener for Outbox {
    fn send_event(&self, event: Event) {
        self.0.lock().push(event);
    }
}

type Terminal = Term<Outbox>;

pub(crate) struct Emulator {
    term: Terminal,
    parser: Processor,
    tap: Tap,
    outbox: Outbox,
    palette: Palette,
    size: Size,
    history: usize,
    windows_keys: bool,
    lines: Lines,
    /// Nothing but empty lines so far.
    unused: bool,
    query: Option<Query>,
    /// Which screen has seen every change so far. Another one needs everything once.
    follower: u64,
    /// Everything has to be copied again.
    repaint: bool,
    stamp: u64,
}

impl Emulator {
    pub fn new(size: Size, history: usize, palette: Palette) -> Self {
        let (size, outbox) = (size.clamped(), Outbox::default());
        let config = Config {
            scrolling_history: history,
            // Marks "not chosen by the program": see `CursorShape::from_theirs`.
            default_cursor_style: CursorStyle {
                shape: Shape::HollowBlock,
                blinking: false,
            },
            // A double-click takes a whole path or address, so a colon doesn't end a word.
            semantic_escape_chars: ",│`|\"' ()[]{}<>\t".into(),
            ..Config::default()
        };
        Self {
            term: Term::new(config, &size, outbox.clone()),
            parser: Processor::new(),
            tap: Tap::default(),
            outbox,
            palette,
            size,
            history,
            windows_keys: false,
            lines: Lines::Seen,
            unused: true,
            query: None,
            follower: 0,
            repaint: false,
            stamp: 0,
        }
    }

    /// Reads a piece of output.
    pub fn feed(&mut self, bytes: &[u8]) -> Effects {
        let mut effects = Effects::default();
        let (mut read, mut output) = (0, false);
        let term = &mut Limited(&mut self.term);
        self.tap.feed(bytes, |piece| match piece {
            Piece::Output(bytes) => {
                self.parser.advance(term, bytes);
                (read, output) = (read + bytes.len(), true);
            }
            Piece::Skipped => {
                self.parser.advance(term, REST);
                read += REST.len();
            }
            Piece::Mark(Mark::Win32Input(on)) => {
                self.windows_keys = on;
                if on {
                    self.lines = Lines::Seen;
                }
            }
            Piece::Mark(mark) => effects.marks.push(mark),
        });
        self.stay_in_history();
        // Inside a synchronized update nothing is drawn until it ends.
        effects.drawn = output && self.parser.sync_bytes_count() < read;
        if self.unused && self.term.history_size() > 0 {
            self.forget_empty_history();
        }
        self.collect(&mut effects);
        effects
    }

    /// What comes from now on is what the console of Windows draws. A newer one begins by asking for Windows keys, and
    /// leaves the ends of long lines to the terminal. Whoever doesn't ask is the one of Windows 10.
    #[cfg_attr(not(windows), allow(dead_code, reason = "only Windows has it"))]
    pub fn begin_console(&mut self) {
        self.lines = Lines::Guessed;
    }

    /// While somebody reads the history, `alacritty_terminal` moves the view up for every new line, also for those that
    /// a program scrolls inside a part of the screen and that never get there. The view ends up above the first line.
    fn stay_in_history(&mut self) {
        let grid = self.term.grid();
        if grid.display_offset() > grid.history_size() {
            self.scroll(Scroll::Top);
        }
    }

    /// ConPTY begins by clearing the screen, which moves an empty line into the history. Nobody wants to scroll there.
    fn forget_empty_history(&mut self) {
        let grid = self.term.grid();
        let above = grid.topmost_line().0..0;
        self.unused = above.into_iter().all(|line| grid[Line(line)].is_clear());
        if self.unused {
            self.clear_history();
        }
    }

    /// When a synchronized update has taken long enough: until then its output is held back. Usually the program ends
    /// it itself.
    pub fn held_until(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Shows what a synchronized update has held back.
    pub fn release(&mut self) -> Effects {
        self.parser.stop_sync(&mut Limited(&mut self.term));
        self.stay_in_history();
        let mut effects = Effects {
            drawn: true,
            ..Effects::default()
        };
        self.collect(&mut effects);
        effects
    }

    fn collect(&mut self, effects: &mut Effects) {
        for event in self.outbox.0.lock().drain(..) {
            match event {
                Event::PtyWrite(text) => effects.replies.extend(text.into_bytes()),
                Event::ColorRequest(index, format) => {
                    let Rgb(r, g, b) = self.palette.indexed(self.term.colors(), index);
                    let color = alacritty_terminal::vte::ansi::Rgb { r, g, b };
                    effects.replies.extend(format(color).into_bytes());
                }
                Event::TextAreaSizeRequest(format) => {
                    let known = self.size.cell.0 > 0 && self.size.cell.1 > 0;
                    // The answer is counted in 16 bits.
                    let fits = |cells: u16, pixels: u16| cells.checked_mul(pixels).is_some();
                    if known
                        && fits(self.size.columns, self.size.cell.0)
                        && fits(self.size.rows, self.size.cell.1)
                    {
                        let text = format(self.size.window());
                        effects.replies.extend(text.into_bytes());
                    }
                }
                Event::Title(title) => effects.title = Some(Some(title)),
                Event::ResetTitle => effects.title = Some(None),
                Event::Bell => effects.bell = true,
                // What is about the clipboard stops at the tap.
                Event::ClipboardStore(..)
                | Event::ClipboardLoad(..)
                | Event::MouseCursorDirty
                | Event::CursorBlinkingChange
                | Event::Wakeup
                | Event::Exit
                | Event::ChildExit(_) => {}
            }
        }
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// Returns whether the number of cells changed.
    pub fn resize(&mut self, size: Size) -> bool {
        let size = size.clamped();
        let same = (self.size.columns, self.size.rows) == (size.columns, size.rows);
        self.size = size;
        if same {
            return false;
        }
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            // The lines below a full-screen program need the same care, and only the screen in front can be reached.
            let mut front = self.term.grid().clone();
            self.term.swap_alt();
            self.resize_like_the_console(size);
            self.term.swap_alt();
            front.resize(false, size.screen_lines(), size.columns());
            *self.term.grid_mut() = front;
        } else {
            self.resize_like_the_console(size);
        }
        self.repaint = true;
        true
    }

    /// Changes the size so that the same line stays at the top of the screen, if the cursor has room below it.
    ///
    /// The console does it like this, and draws its whole screen again after it. `alacritty_terminal` keeps the bottom
    /// where it is and takes lines out of the history to fill a taller screen. The console doesn't know those, and
    /// would draw over them: each time a window is maximized, a part of its history would be gone.
    fn resize_like_the_console(&mut self, size: Size) {
        let wrapped_again = self.term.columns() != size.columns();
        let grid = self.term.grid_mut();
        let cursor = grid.cursor.point.line;
        if wrapped_again && grid.history_size() > 0 {
            // For the console the first line begins here, also if we know that it goes back into the history.
            let last = grid.last_column();
            grid[Line(-1)][last].flags.remove(Flags::WRAPLINE);
        }
        let ends = |lines: Range<i32>| lines.filter(|line| !wraps(&self.term, Line(*line))).count();
        let lines_above_cursor = ends(0..cursor.0);

        self.term.resize(size);

        let (top, new_cursor) = (self.term.topmost_line(), self.term.grid().cursor.point.line);
        // Where the line is now that was the first.
        let first = if wrapped_again {
            let start = |line| start_of(&self.term, Lines::Seen, line, usize::MAX);
            let mut first = start(new_cursor);
            for _ in 0..lines_above_cursor {
                if first == top {
                    break;
                }
                first = start(first - 1i32);
            }
            first
        } else {
            new_cursor - cursor
        };
        let grid = self.term.grid_mut();
        let rows = grid.screen_lines();
        let template = std::mem::take(&mut grid.cursor.template); // new lines have no colour
        let moved = if first > 0 {
            grid.scroll_up(&(Line(0)..Line(rows as i32)), first.0 as usize);
            for cursor in [&mut grid.cursor, &mut grid.saved_cursor] {
                cursor.point.line = (cursor.point.line - first.0).max(Line(0));
            }
            first.0
        } else {
            let mut last = grid.bottommost_line();
            while last > grid.cursor.point.line && grid[last].is_clear() {
                last -= 1i32;
            }
            let empty = grid.bottommost_line() - last;
            let back = (-first.0).min(empty.0).min(grid.history_size() as i32);
            if back > 0 {
                // Growing takes lines from the history, and shrinking drops the empty ones below the cursor.
                let columns = grid.columns();
                grid.resize(false, rows + back as usize, columns);
                grid.resize(false, rows, columns);
            }
            -back
        };
        self.term.grid_mut().cursor.template = template;
        if moved != 0 {
            let selection = self.term.selection.take();
            let all = Line(0)..Line(rows as i32);
            self.term.selection =
                selection.and_then(|selection| selection.rotate(&self.term, &all, moved));
        }
    }

    pub fn set_palette(&mut self, palette: Palette) {
        self.repaint |= self.palette != palette;
        self.palette = palette;
    }

    /// For a new shell in the same terminal: what was there moves into the history, and nothing stays switched on that
    /// a program before had wanted.
    pub fn start_over(&mut self) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.term.swap_alt();
        }
        self.windows_keys = false;
        (self.parser, self.tap) = Default::default();
        for mode in [1, 6, 1000, 1002, 1003, 1004, 1005, 1006, 1007, 2004] {
            self.feed(format!("\x1b[?{mode}l").as_bytes());
        }
        // Colours, line wrapping, cursor, insert mode, margins, character set. Then the console begins at the top.
        self.feed(
            b"\x1b[0m\x1b[?7h\x1b[?25h\x1b[0 q\x1b[4l\x1b[r\x1b(B\x0f\x1b[?1007h\x1b[2J\x1b[H",
        );
        self.scroll(Scroll::Bottom);
        self.repaint = true;
    }

    /// An empty screen, after an error of ours in the middle of a change to the old one.
    pub fn recover(&mut self) {
        let new = Self::new(self.size, self.history, self.palette);
        let old = std::mem::replace(self, new);
        self.stamp = old.stamp;
        self.windows_keys = old.windows_keys;
        self.lines = old.lines;
    }

    // --- drawing ---------------------------------------------------------------------------------------------------

    /// Copies what changed. Returns whether the screen looks different.
    pub fn update(&mut self, screen: &mut Screen) -> bool {
        self.stamp += 1;
        let (columns, rows) = (self.term.columns(), self.term.screen_lines());
        let mut changed = false;
        let mut all = std::mem::take(&mut self.repaint) || self.follower != screen.id;
        self.follower = screen.id;
        if screen.columns != columns || screen.rows.len() != rows {
            screen.rows.resize_with(rows, Row::default);
            screen.columns = columns;
            (all, changed) = (true, true);
        }
        let damaged: Vec<usize> = match self.term.damage() {
            TermDamage::Partial(lines) if !all => lines.map(|line| line.line).collect(),
            _ => (0..rows).collect(),
        };
        self.term.reset_damage();

        let (grid, colors) = (self.term.grid(), self.term.colors());
        let offset = grid.display_offset();
        for at in damaged {
            let Some(row) = screen.rows.get_mut(at) else {
                continue;
            };
            let line = &grid[Line(at as i32 - offset as i32)][..];
            changed |= row.copy(line, &self.palette, colors, &mut screen.scratch, self.stamp);
        }

        let selected = self.selected_cells().map(|range| {
            let place = |point: Point| (point.line.0 + offset as i32, point.column.0);
            Selected {
                start: place(range.start),
                end: place(range.end),
                block: range.is_block,
            }
        });
        let scroll = ScrollPosition {
            above: grid.history_size() - offset,
            below: offset,
        };
        let matches = self
            .query
            .as_ref()
            .map(|query| query.in_view(&self.term, self.lines))
            .unwrap_or_default();
        let indexed = |name| self.palette.indexed(colors, name as usize);
        use alacritty_terminal::vte::ansi::NamedColor;
        let new = (
            self.cursor(),
            selected,
            scroll,
            matches,
            indexed(NamedColor::Background),
            indexed(NamedColor::Cursor),
        );
        let old = (
            screen.cursor,
            screen.selected,
            screen.scroll,
            std::mem::take(&mut screen.matches),
            screen.background,
            screen.cursor_color,
        );
        changed |= new != old;
        (
            screen.cursor,
            screen.selected,
            screen.scroll,
            screen.matches,
            screen.background,
            screen.cursor_color,
        ) = new;
        screen.modes = self.modes();
        changed
    }

    /// Not from `Term::renderable_content`: that panics when only the second half of a wide character is left in the
    /// first column, with the cursor on it.
    fn cursor(&self) -> Option<Cursor> {
        if !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let (grid, style) = (self.term.grid(), self.term.cursor_style());
        let shape = CursorShape::from_theirs(style.shape)?;
        let mut point = grid.cursor.point;
        if grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) && point.column > 0 {
            point.column -= 1;
        }
        let row = usize::try_from(point.line.0 + grid.display_offset() as i32).ok()?;
        Some(Cursor {
            row,
            column: point.column.0,
            shape,
            blinks: match (shape, style.blinking) {
                (CursorShape::Default, false) => None,
                (_, blinks) => Some(blinks),
            },
            wide: grid[point].flags.contains(Flags::WIDE_CHAR),
        })
        .filter(|cursor| cursor.row < self.term.screen_lines())
    }

    pub fn modes(&self) -> Modes {
        let theirs = *self.term.mode();
        let mut modes = Modes::empty();
        for (mode, ours) in [
            (TermMode::APP_CURSOR, Modes::APP_CURSOR),
            (TermMode::BRACKETED_PASTE, Modes::BRACKETED_PASTE),
            (TermMode::MOUSE_REPORT_CLICK, Modes::MOUSE_CLICKS),
            (TermMode::MOUSE_DRAG, Modes::MOUSE_DRAG),
            (TermMode::MOUSE_MOTION, Modes::MOUSE_MOVE),
            (TermMode::SGR_MOUSE, Modes::MOUSE_SGR),
            (TermMode::UTF8_MOUSE, Modes::MOUSE_UTF8),
            (TermMode::ALT_SCREEN, Modes::FULL_SCREEN),
            (TermMode::ALTERNATE_SCROLL, Modes::WHEEL_SENDS_ARROWS),
            (TermMode::FOCUS_IN_OUT, Modes::FOCUS),
        ] {
            modes.set(ours, theirs.contains(mode));
        }
        modes.set(Modes::WINDOWS_KEYS, self.windows_keys);
        modes
    }

    // --- history ---------------------------------------------------------------------------------------------------

    pub fn scroll(&mut self, scroll: Scroll) {
        let lines = |lines: usize| lines.min(self.history + 1) as i32;
        self.term.scroll_display(match scroll {
            Scroll::Up(count) => grid::Scroll::Delta(lines(count)),
            Scroll::Down(count) => grid::Scroll::Delta(-lines(count)),
            Scroll::PageUp => grid::Scroll::PageUp,
            Scroll::PageDown => grid::Scroll::PageDown,
            Scroll::Top => grid::Scroll::Top,
            Scroll::Bottom => grid::Scroll::Bottom,
            Scroll::Above(above) => {
                let grid = self.term.grid();
                let offset = grid.history_size().saturating_sub(above);
                grid::Scroll::Delta(offset as i32 - grid.display_offset() as i32)
            }
        });
        self.outbox.0.lock().clear();
    }

    /// Forgets the lines above the screen.
    pub fn clear_history(&mut self) {
        self.term.clear_screen(ClearMode::Saved);
        self.repaint = true;
    }

    // --- selection -------------------------------------------------------------------------------------------------

    pub fn select(&mut self, what: Select, at: At) {
        let (point, side) = self.point(at);
        let kind = match what {
            Select::Text => SelectionType::Simple,
            Select::Words => SelectionType::Semantic,
            Select::Lines => SelectionType::Lines,
            Select::Block => SelectionType::Block,
        };
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn extend_selection(&mut self, at: At) {
        let (point, side) = self.point(at);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    pub fn select_all(&mut self) {
        let start = Point::new(self.term.topmost_line(), Column(0));
        // Not the empty lines below the last output.
        let grid = self.term.grid();
        let mut last = self.term.bottommost_line();
        while last > grid.cursor.point.line && grid[last].is_clear() {
            last -= 1i32;
        }
        self.select_cells(start, Point::new(last, self.term.last_column()));
    }

    pub(crate) fn select_cells(&mut self, start: Point, end: Point) {
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        self.term.selection = Some(selection);
    }

    /// Returns whether there was one.
    pub fn clear_selection(&mut self) -> bool {
        self.term.selection.take().is_some()
    }

    /// The ends of the selection, on cells that exist. Wide characters are selected as a whole.
    fn selected_cells(&self) -> Option<SelectionRange> {
        let selection = self.term.selection.as_ref()?;
        if selection.is_empty() {
            return None;
        }
        let mut range = selection.to_range(&self.term)?;
        let (grid, last) = (self.term.grid(), self.term.last_column());
        // Dragging from the right half of the last cell gives a start beyond the row.
        range.start.column = range.start.column.min(last);
        range.end.column = range.end.column.min(last);
        if range.start.line < self.term.topmost_line()
            || range.end.line > self.term.bottommost_line()
            || range.start > range.end
        {
            return None;
        }
        if !range.is_block {
            if grid[range.start].flags.contains(Flags::WIDE_CHAR_SPACER) && range.start.column > 0 {
                range.start.column -= 1;
            }
            if grid[range.end].flags.contains(Flags::WIDE_CHAR) && range.end.column < last {
                range.end.column += 1;
            }
        }
        Some(range)
    }

    /// Not `Term::selection_to_string`: that panics for a wide character that was wrapped on the first line.
    pub fn selected_text(&self) -> Option<String> {
        let range = self.selected_cells()?;
        Some(text::between(&self.term, self.lines, &range)).filter(|text| !text.is_empty())
    }

    fn point(&self, at: At) -> (Point, Side) {
        let offset = self.term.grid().display_offset() as i32;
        let row = at.row.clamp(-1, self.term.screen_lines() as isize) as i32;
        // Dragging above the first row takes all of it, and below the last one too.
        let (column, right) = match row {
            ..0 => (0, false),
            row if row >= self.term.screen_lines() as i32 => (usize::MAX, true),
            _ if at.column >= self.term.columns() => (usize::MAX, true),
            _ => (at.column, at.right_half),
        };
        let row = row.clamp(0, self.term.screen_lines() as i32 - 1);
        let column = Column(column).min(self.term.last_column());
        let side = if right { Side::Right } else { Side::Left };
        (Point::new(Line(row - offset), column), side)
    }

    // --- finding ---------------------------------------------------------------------------------------------------

    /// Marks this text wherever it is in view. `None` ends that.
    pub fn highlight(&mut self, query: Option<Query>) {
        self.query = query;
    }

    /// Selects a match and brings it into view. `stay`: the match that is selected now counts too.
    pub fn find(&mut self, direction: Direction, stay: bool) -> Found {
        let Some(query) = &self.query else {
            return Found::default();
        };
        let from = self.selected_cells();
        let (found, place) = query.find(
            &self.term,
            self.lines,
            from.map(|range| range.start),
            direction,
            stay,
        );
        match place {
            Some((start, end)) => {
                self.select_cells(start, end);
                self.term.scroll_to_point(start);
                self.outbox.0.lock().clear();
            }
            None => self.term.selection = None,
        }
        found
    }

    /// Counts the matches. Selects nothing and stays where it is.
    pub fn count_matches(&self) -> Found {
        let Some(query) = &self.query else {
            return Found::default();
        };
        let selected = self.selected_cells().map(|range| range.start);
        query.count(&self.term, self.lines, selected)
    }

    // --- links -----------------------------------------------------------------------------------------------------

    pub fn link(&self, row: usize, column: usize) -> Option<Link> {
        if row >= self.term.screen_lines() || column >= self.term.columns() {
            return None;
        }
        links::at(&self.term, self.lines, row, Column(column))
    }
}
