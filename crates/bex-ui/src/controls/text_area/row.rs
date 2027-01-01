//! A row as it is drawn.
//!
//! What is drawn is not always what is in the text: a tab is a few spaces, a control character is a sign, and a row with
//! Hebrew in it gets marks without a width in front and behind. Here the places of both are turned into each other.

use std::ops::Range;

use gpui::{Font, Hsla, Pixels, ShapedLine, TextRun, UnderlineStyle, Window, px};
use unicode_bidi::{BidiClass, bidi_class};

use super::{
    breaks::{TAB, shown},
    document::TextDocument,
};
use crate::controls::text_field::Letters;

const LEFT_TO_RIGHT: char = '\u{200E}';
const RIGHT_TO_LEFT: char = '\u{200F}';

/// How far a letter with a direction is looked for. Without an end, a file that is one line of digits would be read whole
/// for every row of it.
const NEAR: usize = 1_024;

/// The direction of a letter, `None` for digits, signs and spaces.
fn direction(letter: char) -> Option<bool> {
    if letter.is_ascii() {
        return letter.is_ascii_alphabetic().then_some(false);
    }
    match bidi_class(letter) {
        BidiClass::L => Some(false),
        BidiClass::R | BidiClass::AL => Some(true),
        _ => None,
    }
}

fn mark_of(rtl: bool) -> char {
    if rtl { RIGHT_TO_LEFT } else { LEFT_TO_RIGHT }
}

/// The text that is shaped for a row.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Shown {
    pub text: String,
    /// The marks in front, in bytes.
    lead: usize,
    /// What lies between the marks.
    len: usize,
    /// The line runs from right to left.
    pub rtl: bool,
    /// The letters that are drawn as something else: where they are in the row and behind the marks, and how long in both.
    others: Vec<Other>,
}

#[derive(Debug, PartialEq)]
struct Other {
    at: usize,
    shown: usize,
    len: usize,
    shown_len: usize,
}

impl Shown {
    /// The row `part` of a line.
    pub fn new(line: &str, part: Range<usize>) -> Self {
        let row = &line[part.clone()];
        let near = |at: usize| (at..line.len().min(at + 4)).find(|at| line.is_char_boundary(*at));
        let after = near(line.len().min(part.end + NEAR)).unwrap_or(line.len());
        let before = near(part.start.saturating_sub(NEAR)).unwrap_or(0);
        let rtl = line[..near(NEAR.min(line.len())).unwrap_or(line.len())]
            .chars()
            .find_map(direction)
            .unwrap_or(false);
        // Digits, signs and spaces take their place from the letters around them, which may be in another row.
        let last = line[before..part.start].chars().rev().find_map(direction);
        let last = last.unwrap_or(rtl);
        let next = line[part.end..after].chars().find_map(direction);
        let next = next.unwrap_or(rtl);
        let leftwards =
            |letter| direction(letter) == Some(true) || bidi_class(letter) == BidiClass::AN;
        let marked = rtl || last || next || !row.is_ascii() && row.chars().any(leftwards);

        let mut out = Self {
            rtl,
            ..Self::default()
        };
        if marked {
            out.text.push(mark_of(rtl));
            if last != rtl {
                out.text.push(mark_of(last));
            }
        }
        out.lead = out.text.len();
        if row
            .chars()
            .all(|letter| letter != '\t' && shown(letter).is_none())
        {
            out.text.push_str(row);
        } else {
            let mut column = 0;
            for (at, letter) in row.char_indices() {
                let start = out.text.len();
                let mut add = 1;
                match shown(letter) {
                    _ if letter == '\t' => {
                        add = TAB - column % TAB;
                        out.text.extend(std::iter::repeat_n(' ', add));
                    }
                    Some(sign) => out.text.push(sign),
                    None => out.text.push(letter),
                }
                column += add;
                if letter == '\t' || shown(letter).is_some() {
                    out.others.push(Other {
                        at,
                        shown: start - out.lead,
                        len: letter.len_utf8(),
                        shown_len: out.text.len() - start,
                    });
                }
            }
        }
        out.len = out.text.len() - out.lead;
        if marked && next != rtl {
            out.text.push(mark_of(next));
        }
        out
    }

    /// The bytes of `text` that are not marks.
    pub fn part(&self) -> Range<usize> {
        self.lead..self.lead + self.len
    }

    /// Where a byte of the row is among what is shown of it.
    pub fn of(&self, at: usize) -> usize {
        let before = self.others.partition_point(|other| other.at < at);
        let place = match before.checked_sub(1).map(|index| &self.others[index]) {
            Some(other) => other.shown + other.shown_len + at.saturating_sub(other.at + other.len),
            None => at,
        };
        place.min(self.len)
    }

    /// And back. What is inside a tab is at the nearer end of it.
    pub fn back(&self, shown: usize) -> usize {
        let before = self.others.partition_point(|other| other.shown < shown);
        match before.checked_sub(1).map(|index| &self.others[index]) {
            None => shown,
            Some(other) => match shown.checked_sub(other.shown + other.shown_len) {
                Some(after) => other.at + other.len + after,
                None if (shown - other.shown) * 2 < other.shown_len => other.at,
                None => other.at + other.len,
            },
        }
    }
}

/// The look of the letters.
pub(super) struct Look {
    pub font: Font,
    pub size: Pixels,
    pub color: Hsla,
}

/// A row of the last frame.
pub(super) struct Row {
    pub row: usize,
    /// Its bytes of the text.
    pub bytes: Range<usize>,
    /// Its line ends here, and not only its room.
    pub ends: bool,
    pub shown: Shown,
    pub shape: ShapedLine,
    pub letters: Letters,
    /// The distance from the left edge.
    pub left: Pixels,
}

impl Row {
    pub fn new(document: &TextDocument, row: usize, look: &Look, window: &Window) -> Self {
        let (bytes, ends) = document.row(row);
        let line = document.line(document.line_of(bytes.start));
        let part = bytes.start - line.start..bytes.end - line.start;
        let shown = Shown::new(&document.text()[line], part);
        let marked = document.marked().unwrap_or(0..0);
        let place = |at: usize| match shown.text.len() {
            0 => 0,
            _ => shown.part().start + shown.of(at.clamp(bytes.start, bytes.end) - bytes.start),
        };
        let marked = place(marked.start)..place(marked.end);
        let cuts = [0, marked.start, marked.end, shown.text.len()];
        let runs: Vec<TextRun> = cuts
            .windows(2)
            .filter(|cut| cut[0] < cut[1])
            .map(|cut| TextRun {
                len: cut[1] - cut[0],
                font: look.font.clone(),
                color: look.color,
                background_color: None,
                underline: marked.contains(&cut[0]).then_some(UnderlineStyle {
                    color: Some(look.color),
                    thickness: px(1.),
                    wavy: false,
                }),
                strikethrough: None,
            })
            .collect();
        let shape =
            window
                .text_system()
                .shape_line(shown.text.clone().into(), look.size, &runs, None);
        let letters = Letters::of_part(&shown.text, shown.part(), shown.rtl, &shape);
        Self {
            row,
            bytes,
            ends,
            shown,
            shape,
            letters,
            left: px(0.),
        }
    }

    /// Where the caret before a byte of the text is, from the row's own left end.
    pub fn caret(&self, offset: usize) -> Pixels {
        let at = offset.clamp(self.bytes.start, self.bytes.end) - self.bytes.start;
        self.letters.caret(self.shown.of(at))
    }

    /// The byte of the text that is nearest to `x`.
    pub fn nearest(&self, x: Pixels) -> usize {
        if self.bytes.is_empty() {
            return self.bytes.start;
        }
        let at = self.shown.back(self.letters.nearest(x));
        (self.bytes.start + at).min(self.bytes.end)
    }

    /// What a selection covers of it.
    pub fn cover(&self, selection: &Range<usize>) -> Vec<Range<Pixels>> {
        let at = |offset: usize| {
            let offset = offset.clamp(self.bytes.start, self.bytes.end);
            self.shown.of(offset - self.bytes.start)
        };
        self.letters
            .cover(&(at(selection.start)..at(selection.end)))
    }
}
