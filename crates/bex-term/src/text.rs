//! Lines of the grid as text, with the way back from a character to its cell.

use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line, Point},
    selection::SelectionRange,
    term::cell::{Cell, Flags},
};

use crate::limits::WRITTEN;

/// One line as the program wrote it, however many rows it takes. Reused from line to line.
#[derive(Default)]
pub(crate) struct Text {
    pub chars: Vec<char>,
    columns: Vec<u16>,
    /// Where each row starts in `chars`.
    rows: Vec<(usize, i32)>,
}

/// Cells that hold nothing of their own.
const FILLER: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);

pub(crate) fn wraps<T>(term: &Term<T>, line: Line) -> bool {
    let last = term.last_column();
    term.grid()[line][last].flags.contains(Flags::WRAPLINE)
}

/// How to tell that a line goes on in the next row, for copying, finding and links.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Lines {
    /// The terminal saw it run over the edge.
    #[default]
    Seen,
    /// The console of Windows 10 ends every row it draws, also in the middle of a line that is too long for the window.
    /// So a row that is full to its last cell is taken for one that goes on, as xterm.js does there. A line that is just
    /// as long as the window is wide gets the next one appended; without this, every longer one would be cut.
    ///
    /// A row can also end in the space between two words. The console writes that one, but often it also fills up a line
    /// that is a little shorter than the window. So it has to be a single space with text on both sides, and not after
    /// the dots with which PowerShell cuts a table: the rows of those are just one cell short.
    Guessed,
}

impl Lines {
    fn go_on<T>(self, term: &Term<T>, line: Line) -> bool {
        if wraps(term, line) || self == Self::Seen || line >= term.bottommost_line() {
            return wraps(term, line);
        }
        let cells = &term.grid()[line][..];
        let holds =
            |cell: &Cell| !cell.c.is_whitespace() || cell.flags.contains(Flags::WIDE_CHAR_SPACER);
        match cells {
            [.., last] if holds(last) => true,
            [before @ .., word, last] if last.flags.contains(WRITTEN) => {
                let dots = before.iter().rev().take_while(|cell| cell.c == '.').count();
                let cut = word.c == '…' || word.c == '.' && dots >= 2;
                holds(word) && !cut && holds(&term.grid()[line + 1i32][Column(0)])
            }
            _ => false,
        }
    }
}

/// The row where the line starts that `line` is a part of, looking back over at most `most` rows.
pub(crate) fn start_of<T>(term: &Term<T>, lines: Lines, line: Line, most: usize) -> Line {
    let top = term.topmost_line();
    let most = most.min((line.0 - top.0).max(0) as usize);
    let (mut start, top) = (line, line - most);
    while start > top && lines.go_on(term, start - 1i32) {
        start -= 1i32;
    }
    start
}

impl Text {
    /// Reads from `first` to the end of its line, or to `last`. Returns the row after it.
    pub fn read<T>(
        &mut self,
        term: &Term<T>,
        lines: Lines,
        first: Line,
        last: Line,
        change: impl Fn(char) -> char,
    ) -> Line {
        self.chars.clear();
        self.columns.clear();
        self.rows.clear();
        let mut line = first;
        loop {
            self.rows.push((self.chars.len(), line.0));
            let cells = &term.grid()[line][..];
            let continues = lines.go_on(term, line);
            let used = if continues {
                cells.len()
            } else {
                let last = cells.iter().rposition(|cell| cell.c != ' ');
                last.map_or(0, |last| last + 1)
            };
            for (column, cell) in cells[..used].iter().enumerate() {
                if !cell.flags.intersects(FILLER) {
                    self.chars.push(change(cell.c));
                    self.columns.push(column as u16);
                }
            }
            line += 1i32;
            if !continues || line > last {
                return line;
            }
        }
    }

    /// The cell of a character.
    pub fn point(&self, at: usize) -> Point {
        let row = self.rows.partition_point(|(start, _)| *start <= at) - 1;
        let column = self.columns.get(at).copied().unwrap_or_default();
        Point::new(Line(self.rows[row].1), Column(column as usize))
    }

    /// The character in a cell, or in the cell before it for the second half of a wide one.
    pub fn index(&self, point: Point) -> Option<usize> {
        let row = self
            .rows
            .iter()
            .position(|(_, line)| *line == point.line.0)?;
        let start = self.rows[row].0;
        let end = self
            .rows
            .get(row + 1)
            .map_or(self.chars.len(), |(end, _)| *end);
        let columns = &self.columns[start..end];
        let after = columns.partition_point(|column| *column as usize <= point.column.0);
        let at = after.checked_sub(1)?;
        // Not beyond the end of the text.
        (columns[at] as usize + 2 > point.column.0).then_some(start + at)
    }
}

/// Splits the cells from `start` to `end` into stretches, one per row.
pub(crate) fn by_row(
    start: Point,
    end: Point,
    columns: usize,
) -> impl Iterator<Item = (i32, std::ops::Range<usize>)> {
    (start.line.0..=end.line.0).map(move |line| {
        let from = if line == start.line.0 {
            start.column.0
        } else {
            0
        };
        let to = if line == end.line.0 {
            end.column.0 + 1
        } else {
            columns
        };
        (line, from..to)
    })
}

/// The text of a selection. Lines that were wrapped are whole, and spaces after the end of a line are left out.
pub(crate) fn between<T>(term: &Term<T>, lines: Lines, range: &SelectionRange) -> String {
    let (mut text, last) = (String::new(), term.last_column().0);
    for line in range.start.line.0..=range.end.line.0 {
        let whole = |edge: Line| !range.is_block && edge.0 != line;
        let from = if whole(range.start.line) {
            0
        } else {
            range.start.column.0
        };
        let to = if whole(range.end.line) {
            last
        } else {
            range.end.column.0
        };
        let cells = &term.grid()[Line(line)][..];
        let continues = !range.is_block && lines.go_on(term, Line(line));
        let used = match cells.iter().rposition(|cell| cell.c != ' ') {
            _ if continues => cells.len(),
            Some(last) => last + 1,
            None => 0,
        };
        let mut tab = false;
        for (column, cell) in cells.iter().enumerate().take(used.min(to + 1)).skip(from) {
            // A tab is one cell, and the empty ones to the next stop belong to it.
            tab &= cell.c == ' ' && column % 8 != 0;
            if tab || cell.flags.intersects(FILLER) {
                continue;
            }
            tab = cell.c == '\t';
            text.push(cell.c);
            text.extend(cell.zerowidth().into_iter().flatten());
        }
        if !continues && line != range.end.line.0 {
            text.push('\n');
        }
    }
    text
}
