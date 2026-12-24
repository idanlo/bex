//! Rows of a table, packed: one text for many cells instead of an allocation for each.

use std::{borrow::Cow, sync::Arc};

use crate::model::{Cell, TableRow};

/// Rows in a chunk. Only the last of a table has fewer.
pub const ROWS: usize = 256;
/// Characters of a cell that are kept. Nobody reads more in a grid.
pub const LONGEST: usize = 512;
/// Columns that are kept. Excel allows 16,384, which is a trap when every row uses them.
pub const COLUMNS: usize = 1024;

#[derive(Default)]
pub struct Chunk {
    text: String,
    /// Where each cell's text ends, times two, plus one if it is a number.
    ends: Vec<u32>,
    /// Where each row's cells end in `ends`.
    rows: Vec<u32>,
    /// See [`widths`](Self::widths).
    widths: Vec<u16>,
}

impl Chunk {
    /// Adds a cell to the row that isn't ended yet.
    pub fn cell(&mut self, text: &str, numeric: bool) {
        if self.open_cells() >= COLUMNS {
            return;
        }
        self.text.push_str(&one_line(text));
        self.ends
            .push((self.text.len() as u32) << 1 | u32::from(numeric));
    }

    /// Cells of the row that isn't ended yet.
    pub fn open_cells(&self) -> usize {
        self.ends.len() - self.rows.last().map_or(0, |end| *end as usize)
    }

    /// Takes back what was added since the last row ended.
    pub fn drop_open_row(&mut self) {
        self.ends.truncate(self.ends.len() - self.open_cells());
        self.text
            .truncate(self.end_before(self.ends.len()) as usize);
    }

    pub fn end_row(&mut self) {
        let start = self.rows.last().map_or(0, |end| *end as usize);
        // Empty cells at the end say nothing.
        while self.ends.len() > start
            && self.ends.last().map(|end| end >> 1) == Some(self.end_before(self.ends.len() - 1))
        {
            self.ends.pop();
        }
        self.rows.push(self.ends.len() as u32);
    }

    fn end_before(&self, cell: usize) -> u32 {
        cell.checked_sub(1).map_or(0, |i| self.ends[i] >> 1)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// The cells of a row: text, and whether it is a number.
    fn cells(&self, row: usize) -> impl ExactSizeIterator<Item = (&str, bool)> {
        let end = self.rows.get(row).map_or(0, |end| *end as usize);
        let start = row.checked_sub(1).and_then(|before| self.rows.get(before));
        let start = start.map_or(0, |start| *start as usize).min(end);
        (start..end).map(|cell| {
            let text = self.end_before(cell) as usize..(self.ends[cell] >> 1) as usize;
            (&self.text[text], self.ends[cell] & 1 == 1)
        })
    }

    pub fn row(&self, row: usize) -> TableRow {
        self.cells(row)
            .map(|(text, numeric)| Cell {
                text: text.into(),
                numeric,
            })
            .collect()
    }

    /// The most cells any row has.
    pub fn columns(&self) -> u32 {
        (0..self.len())
            .map(|row| self.cells(row).len())
            .max()
            .unwrap_or(0) as u32
    }

    /// How much room each column needs for its widest cell, in characters: see [`room`]. Known once it is
    /// [finished](Self::finish).
    pub fn widths(&self) -> &[u16] {
        &self.widths
    }

    pub fn byte_len(&self) -> usize {
        self.text.capacity()
            + (self.ends.capacity() + self.rows.capacity()) * size_of::<u32>()
            + self.widths.capacity() * size_of::<u16>()
    }

    /// What it will hold once it has shrunk.
    pub fn used(&self) -> usize {
        self.text.len() + (self.ends.len() + self.rows.len()) * size_of::<u32>()
    }

    /// No more rows come: measures the columns, and gives back the memory that was reserved for more.
    pub fn finish(&mut self) {
        let mut widths = vec![0; self.columns() as usize];
        for row in 0..self.len() {
            for (width, (text, _)) in widths.iter_mut().zip(self.cells(row)) {
                *width = room(text).max(*width);
            }
        }
        self.widths = widths;
        self.text.shrink_to_fit();
        self.ends.shrink_to_fit();
        self.rows.shrink_to_fit();
    }
}

/// How much room a text needs, in characters of 0.53 em: a digit of Segoe UI, or a small letter with those that are
/// narrower. Letters of double width count twice, and what is mostly capitals, `m` or `%` counts for more than its number
/// of characters: "SUMMARY" does not fit where "invoice" does.
fn room(text: &str) -> u16 {
    let (mut count, mut quarters) = (0u16, 0u16);
    for c in text.chars() {
        let (one, wide) = match c {
            'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | '`' | ' ' => (1, 2),
            'r' | 't' | 'f' | 'J' | '(' | ')' | '[' | ']' | '{' | '}' | '/' | '\\' | '"' | '*' => {
                (1, 3)
            }
            'M' | 'W' | 'm' | '%' | '@' | '&' => (1, 7),
            'A'..='Z' | 'w' | '+' | '=' | '<' | '>' | '~' | '#' => (1, 5),
            c if c as u32 >= 0x1100 => (2, 8),
            _ => (1, 4),
        };
        count += one;
        quarters += wide;
    }
    // A cell has at most `LONGEST` characters.
    count.max(quarters.div_ceil(4))
}

/// What the columns of several chunks need: [`TableDoc::widths`](crate::model::TableDoc::widths).
pub fn widest(chunks: impl IntoIterator<Item = Option<Arc<Chunk>>>) -> Option<Vec<u16>> {
    let mut widest = Vec::new();
    for chunk in chunks {
        let chunk = chunk?;
        let widths = chunk.widths();
        if widest.len() < widths.len() {
            widest.resize(widths.len(), 0);
        }
        for (widest, width) in widest.iter_mut().zip(widths) {
            *widest = (*widest).max(*width);
        }
    }
    Some(widest)
}

/// A cell is shown on one line, and not without end.
fn one_line(text: &str) -> Cow<'_, str> {
    let cut = text.char_indices().nth(LONGEST).map(|(at, _)| at);
    if cut.is_none() && !text.contains(['\n', '\r', '\t']) {
        return text.into();
    }
    let mut line: String = text[..cut.unwrap_or(text.len())]
        .replace("\r\n", " ")
        .replace(['\n', '\r', '\t'], " ");
    if cut.is_some() {
        line.push('…');
    }
    line.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitals_need_more_room() {
        let needs = |texts: &[(&str, u16)]| {
            for (text, letters) in texts {
                assert_eq!(room(text), *letters, "{text}");
            }
        };
        needs(&[("", 0), ("12346078.00", 11), ("-1,234.50", 9)]);
        needs(&[
            ("Customer 400", 12),
            ("illicit", 7),
            ("漢字", 4),
            ("דנה", 3),
        ]);
        needs(&[("SUMMARY", 10), ("mmmm", 7), ("100%", 5)]);
        assert_eq!(usize::from(room(&"W".repeat(LONGEST))), LONGEST * 7 / 4);
    }

    #[test]
    fn packs_rows() {
        let mut chunk = Chunk::default();
        chunk.cell("a", false);
        chunk.cell("", false);
        chunk.cell("1,5", true);
        chunk.cell("", false);
        assert_eq!(chunk.open_cells(), 4);
        chunk.end_row();
        chunk.end_row();
        chunk.cell("two\r\nlines 漢字", false);
        chunk.end_row();
        assert_eq!((chunk.len(), chunk.columns()), (3, 3));
        let texts = |row| {
            let row = chunk.row(row);
            row.iter().map(|c| c.text.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(texts(0), ["a", "", "1,5"]);
        assert!(texts(1).is_empty() && texts(9).is_empty());
        assert_eq!(texts(2), ["two lines 漢字"]);
        assert!(chunk.row(0)[2].numeric && !chunk.row(0)[0].numeric);
        assert!(chunk.widths().is_empty());
        chunk.finish();
        assert_eq!(chunk.widths(), [14, 0, 3]);

        let used = chunk.used();
        chunk.cell("not", false);
        chunk.cell("this", true);
        chunk.drop_open_row();
        chunk.drop_open_row();
        assert_eq!(
            (chunk.used(), chunk.open_cells(), chunk.len()),
            (used, 0, 3)
        );
        assert_eq!(&*chunk.row(2)[0].text, "two lines 漢字");

        let mut long = Chunk::default();
        long.cell(&"é".repeat(5000), false);
        (0..COLUMNS + 9).for_each(|_| long.cell("x", false));
        long.end_row();
        assert_eq!(long.row(0)[0].text.chars().count(), LONGEST + 1);
        assert_eq!(long.columns() as usize, COLUMNS);
    }
}
