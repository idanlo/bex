//! Takes long blocks apart, so that none of them takes long to draw. Whoever draws them builds and measures only those in
//! view, but each of them whole, and on the thread that must never wait.
//!
//! A table becomes several with some of the rows each, and a paragraph with 20,000 bold words several that follow each
//! other. Few documents that people write have a block that long, and the other blocks stay as they are.

use std::{ops::Range, sync::Arc};

use crate::model::{Block, Column, Rich, RunStyle, columns};

/// What a table or a quote may be to draw as a whole, in cells with a few words each: 25 rows of 8 columns.
const MOST: usize = 200;
/// What is in each part of a longer table. Those at the edges of the view are built for the few rows of them that show.
const ROWS: usize = 80;
/// How much one text may hold.
const TEXT: Limit = Limit {
    bytes: 16 << 10,
    runs: 400,
    lines: 100,
};
/// How much the cells of one row may hold together. A row is not taken apart: longer cells are cut.
const ROW: Limit = Limit {
    bytes: 64 << 10,
    runs: 1600,
    lines: 800,
};
/// More columns would have no room for a letter.
const COLUMNS: usize = 100;

type Runs = [(Range<u32>, RunStyle)];

#[derive(Clone, Copy)]
struct Limit {
    bytes: usize,
    runs: usize,
    lines: usize,
}

impl Limit {
    /// What a text takes of each.
    fn of(text: &str, runs: &Runs) -> Self {
        Self {
            bytes: text.len(),
            runs: runs.len(),
            lines: text.bytes().filter(|byte| *byte == b'\n').count(),
        }
    }

    fn fits(self, most: Self) -> bool {
        self.bytes <= most.bytes && self.runs <= most.runs && self.lines <= most.lines
    }

    fn weight(self) -> usize {
        1 + self.bytes / 256 + self.runs / 8 + self.lines / 2
    }
}

/// The blocks, with the parts of each long one in its place.
pub(super) fn apart(blocks: Vec<Block>) -> Arc<[Block]> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        add(block, &mut out);
    }
    out.into()
}

fn add(block: Block, out: &mut Vec<Block>) {
    match block {
        Block::Heading(level, text) => rich(text, out, |text| Block::Heading(level, text)),
        Block::Paragraph(text) => rich(text, out, Block::Paragraph),
        Block::ListItem {
            depth,
            marker,
            text,
        } => rich(text, out, |text| Block::ListItem {
            depth,
            marker: marker.clone(),
            text,
        }),
        Block::Code(language, code) => {
            if Limit::of(&code, &[]).fits(TEXT) {
                return out.push(Block::Code(language, code));
            }
            let piece =
                |(range, _): (Range<usize>, _)| Block::Code(language.clone(), code[range].into());
            parts(pieces(&code, &[]).into_iter().map(piece), None, out);
        }
        Block::InItem { depth, block } => {
            let mut inside = Vec::new();
            add(*block, &mut inside);
            out.extend(inside.into_iter().map(|block| Block::InItem {
                depth,
                block: Box::new(block),
            }));
        }
        Block::Quote(blocks) => {
            let mut inside = Vec::with_capacity(blocks.len());
            for block in blocks {
                add(block, &mut inside);
            }
            if inside.iter().map(weight).sum::<usize>() <= MOST {
                return out.push(Block::Quote(inside));
            }
            let quotes = inside.into_iter().map(|block| Block::Quote(vec![block]));
            parts(quotes, None, out);
        }
        Block::Table {
            rows,
            header_rows,
            rtl,
        } => table(rows, header_rows, rtl, out),
        block => out.push(block),
    }
}

fn rich(text: Rich, out: &mut Vec<Block>, block: impl Fn(Rich) -> Block) {
    if Limit::of(&text.text, &text.runs).fits(TEXT) {
        return out.push(block(text));
    }
    let pieces = pieces(&text.text, &text.runs);
    let pieces = pieces.into_iter().map(|(range, runs)| {
        block(Rich {
            runs: runs_in(&text, range.clone(), runs),
            text: text.text[range].to_owned(),
            rtl: text.rtl,
            align: text.align,
        })
    });
    parts(pieces, None, out);
}

/// The runs of a part of a text, without the line break at its end: that is not drawn where more follows.
fn runs_in(text: &Rich, range: Range<usize>, runs: Range<usize>) -> Vec<(Range<u32>, RunStyle)> {
    let mut end = range.end;
    if end < text.text.len() && text.text[..end].ends_with('\n') {
        end -= 1;
    }
    let inside = |at: u32| (at as usize).clamp(range.start, end.max(range.start)) - range.start;
    let runs = text.runs[runs].iter().map(|(run, style)| {
        let run = inside(run.start) as u32..inside(run.end) as u32;
        (run, style.clone())
    });
    runs.filter(|(run, _)| !run.is_empty()).collect()
}

/// Where to take a text apart, and which runs are in each part.
fn pieces(text: &str, runs: &Runs) -> Vec<(Range<usize>, Range<usize>)> {
    let mut all = Vec::new();
    let (mut start, mut first) = (0, 0);
    while start < text.len() {
        let end = end_of(text, start, &runs[first..], TEXT);
        let inside = runs[first..].partition_point(|(run, _)| (run.start as usize) < end);
        all.push((start..end, first..first + inside));
        first += runs[first..].partition_point(|(run, _)| run.end as usize <= end);
        start = end;
    }
    all
}

/// How far a text goes from `start` within a limit: up to the end of a line, or of a word, if it has any. `runs` are those
/// that end after `start`.
fn end_of(text: &str, start: usize, runs: &Runs, most: Limit) -> usize {
    let mut end = text.floor_char_boundary(start.saturating_add(most.bytes));
    if let Some((run, _)) = runs.get(most.runs) {
        end = end.min(run.start as usize);
    }
    let mut lines = text[start..end].match_indices('\n');
    if let Some((at, _)) = lines.nth(most.lines.saturating_sub(1)) {
        return start + at + 1;
    }
    if end == text.len() {
        return end;
    }
    let last = &text[start..end];
    let after = |found: Option<(usize, &str)>| {
        let after = found.map(|(at, sign)| at + sign.len());
        // Not where only a few words would be left of it.
        after.filter(|after| *after > last.len() / 2)
    };
    let line = after(last.rmatch_indices('\n').next());
    let word = || after(last.rmatch_indices(char::is_whitespace).next());
    start + line.or_else(word).unwrap_or(last.len())
}

fn table(mut rows: Vec<Vec<Rich>>, header_rows: u8, rtl: bool, out: &mut Vec<Block>) {
    rows.iter_mut().for_each(shorten);
    let all: usize = rows.iter().map(|row| weight_of_row(row)).sum();
    if all <= MOST {
        return out.push(Block::Table {
            rows,
            header_rows,
            rtl,
        });
    }
    let columns = columns(&rows, header_rows);
    let mut groups: Vec<Vec<Vec<Rich>>> = Vec::new();
    let mut room = 0;
    for row in rows {
        let weight = weight_of_row(&row);
        match groups.last_mut() {
            Some(group) if weight <= room => {
                room -= weight;
                group.push(row);
            }
            _ => {
                room = ROWS.saturating_sub(weight);
                groups.push(vec![row]);
            }
        }
    }
    let mut headers = usize::from(header_rows);
    let tables = groups.into_iter().map(|rows| {
        let here = headers.min(rows.len());
        headers -= here;
        Block::Table {
            rows,
            header_rows: here as u8,
            rtl,
        }
    });
    parts(tables, Some(columns), out);
}

/// Cuts the cells of a row that is too much for one, and says so where they end.
fn shorten(row: &mut Vec<Rich>) {
    let cut = |cell: &mut Rich, at: usize| {
        let runs = cell
            .runs
            .partition_point(|(run, _)| (run.start as usize) < at);
        cell.runs.truncate(runs);
        if let Some((run, _)) = cell.runs.last_mut() {
            run.end = run.end.min(at as u32);
        }
        cell.text.truncate(at);
        cell.push("\u{2026}", &RunStyle::default());
    };
    if row.len() > COLUMNS {
        row.truncate(COLUMNS);
        cut(&mut row[COLUMNS - 1], 0);
    }
    let sizes = row.iter().map(|cell| Limit::of(&cell.text, &cell.runs));
    let all = sizes.fold((0, 0, 0), |all, cell| {
        (all.0 + cell.bytes, all.1 + cell.runs, all.2 + cell.lines)
    });
    let (bytes, runs, lines) = all;
    if (Limit { bytes, runs, lines }).fits(ROW) {
        return;
    }
    let cells = row
        .iter()
        .filter(|cell| !cell.text.is_empty())
        .count()
        .max(1);
    let each = Limit {
        bytes: ROW.bytes / cells,
        runs: ROW.runs / cells,
        lines: ROW.lines / cells,
    };
    for cell in row {
        if !Limit::of(&cell.text, &cell.runs).fits(each) {
            let at = end_of(&cell.text, 0, &cell.runs, each);
            cut(cell, at);
        }
    }
}

/// Adds the pieces of one block.
fn parts(
    pieces: impl Iterator<Item = Block>,
    columns: Option<Arc<[Column]>>,
    out: &mut Vec<Block>,
) {
    let mut pieces = pieces.peekable();
    let mut first = true;
    while let Some(block) = pieces.next() {
        out.push(Block::Part {
            block: Box::new(block),
            first: std::mem::take(&mut first),
            last: pieces.peek().is_none(),
            columns: columns.clone(),
        });
    }
}

fn weight(block: &Block) -> usize {
    match block {
        Block::Heading(_, text) | Block::Paragraph(text) | Block::ListItem { text, .. } => {
            Limit::of(&text.text, &text.runs).weight()
        }
        Block::Code(_, code) => Limit::of(code, &[]).weight(),
        Block::InItem { block, .. } | Block::Part { block, .. } => weight(block),
        Block::Quote(blocks) => blocks.iter().map(weight).sum(),
        Block::Table { rows, .. } => rows.iter().map(|row| weight_of_row(row)).sum(),
        _ => 1,
    }
}

fn weight_of_row(row: &[Rich]) -> usize {
    let cells = row.iter();
    cells
        .map(|cell| Limit::of(&cell.text, &cell.runs).weight())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Align, Marker};

    fn plain(text: impl Into<String>) -> Rich {
        Rich {
            text: text.into(),
            ..Default::default()
        }
    }

    /// `count` words, every second one bold.
    fn bold_words(count: usize) -> Rich {
        let mut text = Rich {
            rtl: true,
            align: Align::Center,
            ..Default::default()
        };
        for at in 0..count {
            let style = RunStyle {
                bold: at % 2 == 0,
                ..Default::default()
            };
            text.push("\u{5e9}\u{5dc}\u{5d5}\u{5dd} ", &style);
        }
        text
    }

    /// The parts put together again, as far as a text and its look go.
    fn joined(blocks: &[Block]) -> Rich {
        let mut all = Rich::default();
        for (at, block) in blocks.iter().enumerate() {
            let Block::Part {
                block, first, last, ..
            } = block
            else {
                panic!("{block:?}");
            };
            assert_eq!((*first, *last), (at == 0, at + 1 == blocks.len()));
            let (Block::Paragraph(text) | Block::ListItem { text, .. }) = &**block else {
                panic!("{block:?}");
            };
            assert!(Limit::of(&text.text, &text.runs).fits(TEXT));
            (all.rtl, all.align) = (text.rtl, text.align);
            all.append(text);
        }
        all
    }

    #[test]
    fn usual_blocks_stay_as_they_are() {
        let row = || vec![plain("a"), plain("b")];
        let blocks = vec![
            Block::Heading(1, plain("Title")),
            Block::Paragraph(bold_words(300)),
            Block::Paragraph(Rich::default()),
            Block::Quote(vec![Block::Paragraph(plain("said")), Block::Rule]),
            Block::Code(None, "a\n".repeat(99).into()),
            Block::Table {
                rows: vec![row(); 100],
                header_rows: 1,
                rtl: true,
            },
            Block::PageBreak,
        ];
        assert_eq!(apart(blocks.clone())[..], blocks[..]);
    }

    #[test]
    fn a_long_text_goes_on_in_the_next_part() {
        // Many runs, many letters, many lines.
        for text in [
            bold_words(20_000),
            plain("a word \u{5d5}\u{5e2}\u{5d5}\u{5d3} ".repeat(20_000)),
            plain("line\n".repeat(5_000)),
            plain("\u{5e9}".repeat(50_000)),
            plain("\n".repeat(1_000)),
        ] {
            let parts = apart(vec![Block::Paragraph(text.clone())]);
            assert!(parts.len() > 2);
            assert_eq!(joined(&parts), text);
            let item = Block::ListItem {
                depth: 1,
                marker: Marker::Bullet,
                text: text.clone(),
            };
            assert_eq!(joined(&apart(vec![item])), text);
        }
        // Words stay whole.
        let parts = apart(vec![Block::Paragraph(plain("word ".repeat(10_000)))]);
        for part in parts.iter() {
            let Block::Part { block, .. } = part else {
                panic!();
            };
            assert!(matches!(&**block, Block::Paragraph(text) if text.text.ends_with("word ")));
        }
    }

    #[test]
    fn the_break_at_the_end_of_a_part_has_no_look() {
        let mut text = Rich::default();
        let bold = RunStyle {
            bold: true,
            ..Default::default()
        };
        text.push(&"line\n".repeat(300), &bold);
        let parts = apart(vec![Block::Paragraph(text)]);
        let runs = parts.iter().map(|part| match part {
            Block::Part { block, .. } => match &**block {
                Block::Paragraph(text) => (text.text.len(), text.runs[0].0.clone()),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        });
        assert_eq!(
            runs.collect::<Vec<_>>(),
            [(500, 0..499), (500, 0..499), (500, 0..500)]
        );
    }

    #[test]
    fn a_long_table_comes_in_groups_of_rows() {
        let rows: Vec<_> = (0..5_000)
            .map(|at| {
                (0..8)
                    .map(|column| plain(format!("{at}.{column}")))
                    .collect()
            })
            .collect();
        let table = Block::Table {
            rows: rows.clone(),
            header_rows: 15,
            rtl: true,
        };
        let parts = apart(vec![table, Block::Rule]);
        assert_eq!(parts.len(), 5_000 / 10 + 1);
        let (mut all, mut headers) = (Vec::new(), Vec::new());
        for part in &parts[..500] {
            let Block::Part { block, columns, .. } = part else {
                panic!("{part:?}");
            };
            assert_eq!(columns.as_ref().unwrap().len(), 8);
            let Block::Table {
                rows,
                header_rows,
                rtl: true,
            } = &**block
            else {
                panic!("{block:?}");
            };
            all.extend(rows.clone());
            headers.push(*header_rows);
        }
        assert_eq!(all, rows);
        assert_eq!(headers[..3], [10, 5, 0]);
    }

    #[test]
    fn a_row_is_cut_where_it_is_too_much() {
        let of = |rows: Vec<Vec<Rich>>| {
            let table = Block::Table {
                rows,
                header_rows: 0,
                rtl: false,
            };
            let parts = apart(vec![table]);
            let rows = parts.iter().map(|part| match part {
                Block::Part { block, .. } => match &**block {
                    Block::Table { rows, .. } => rows.clone(),
                    other => panic!("{other:?}"),
                },
                Block::Table { rows, .. } => rows.clone(),
                other => panic!("{other:?}"),
            });
            rows.collect::<Vec<_>>().concat()
        };
        // A page of text in two languages is not too much.
        let page = || plain("a sentence of six words here\n".repeat(200));
        let rows = vec![vec![page(), page()]];
        assert_eq!(of(rows.clone()), rows);
        let cut = of(vec![vec![bold_words(50_000), plain("short")]]);
        assert!(cut[0][0].text.ends_with('\u{2026}'));
        assert!(cut[0][0].runs.len() <= ROW.runs);
        assert!(
            cut[0][0]
                .runs
                .iter()
                .all(|(run, _)| run.end as usize <= cut[0][0].text.len())
        );
        assert_eq!(cut[0][1], plain("short"));
        let wide = of(vec![vec![plain("a"); 50_000]]);
        assert_eq!(
            (wide[0].len(), wide[0][99].text.as_str()),
            (100, "\u{2026}")
        );
    }

    #[test]
    fn long_quotes_and_items_are_taken_apart_inside() {
        let quote = Block::Quote(vec![Block::Paragraph(plain("said")); 1_000]);
        let parts = apart(vec![quote]);
        assert_eq!(parts.len(), 1_000);
        let code = Block::Code(None, "line\n".repeat(1_000).into());
        let inside = Block::InItem {
            depth: 2,
            block: Box::new(Block::Quote(vec![code])),
        };
        let parts = apart(vec![inside]);
        assert_eq!(parts.len(), 10);
        for (at, part) in parts.iter().enumerate() {
            let Block::InItem { depth: 2, block } = part else {
                panic!("{part:?}");
            };
            assert!(matches!(&**block, Block::Part { first, .. } if *first == (at == 0)));
            assert!(weight(block) <= MOST);
        }
    }
}
