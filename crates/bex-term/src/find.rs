//! "Find in terminal": literal text in the history and on the screen.

use std::ops::Range;

use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::cell::Flags,
};

use crate::text::{Lines, Text, by_row, start_of};

/// Which way to go from the current match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// To older lines.
    Up,
    /// To newer lines.
    Down,
}

/// The result of a search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// How many matches there are.
    pub total: usize,
    /// Which of them is selected, counted from 1 at the oldest. 0 if none is.
    pub current: usize,
}

/// The text to look for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Query {
    needle: Vec<char>,
    match_case: bool,
}

impl Query {
    /// `None` for nothing.
    pub fn new(text: &str, match_case: bool) -> Option<Self> {
        let needle: Vec<char> = text
            .chars()
            .map(|char| if match_case { char } else { fold(char) })
            .collect();
        (!needle.is_empty()).then_some(Self { needle, match_case })
    }

    fn read<T>(
        &self,
        text: &mut Text,
        term: &Term<T>,
        lines: Lines,
        first: Line,
        last: Line,
    ) -> Line {
        if self.match_case {
            text.read(term, lines, first, last, |char| char)
        } else {
            text.read(term, lines, first, last, fold)
        }
    }

    /// Where the text is on the rows of the view.
    pub fn in_view<T>(&self, term: &Term<T>, lines: Lines) -> Vec<(usize, Range<usize>)> {
        let (columns, mut out) = (term.columns(), Vec::new());
        let top = Line(-(term.grid().display_offset() as i32));
        let bottom = top + term.screen_lines() - 1i32;
        // A line can fill the whole history. Only so much of it can be part of a match that reaches into the view.
        let reach = self.needle.len() * 2 / columns + 1;
        let mut line = start_of(term, lines, top, reach);
        let mut text = Text::default();
        while line <= bottom {
            let last = (bottom + reach).min(term.bottommost_line());
            line = self.read(&mut text, term, lines, line, last);
            for range in self.matches(&text.chars) {
                let (start, end) = cells(term, &text, range);
                for (at, range) in by_row(start, end, columns) {
                    if (top.0..=bottom.0).contains(&at) {
                        out.push(((at - top.0) as usize, range));
                    }
                }
            }
        }
        out
    }

    /// The next match from a place, going round at the end, and how many there are. Reads the whole history.
    pub fn find<T>(
        &self,
        term: &Term<T>,
        lines: Lines,
        from: Option<Point>,
        direction: Direction,
        stay: bool,
    ) -> (Found, Option<(Point, Point)>) {
        let top = Line(-(term.grid().display_offset() as i32));
        let stay = stay || from.is_none();
        let from = from.unwrap_or_else(|| match direction {
            Direction::Up => Point::new(top + term.screen_lines(), Column(0)),
            Direction::Down => Point::new(top, Column(0)),
        });
        let (mut total, mut text) = (0, Text::default());
        // The one to go to, and the one to take when there is none in that direction.
        let (mut next, mut round) = (None, None);
        let mut line = term.topmost_line();
        while line <= term.bottommost_line() {
            line = self.read(&mut text, term, lines, line, term.bottommost_line());
            for range in self.matches(&text.chars) {
                total += 1;
                let start = text.point(range.start);
                let here = stay && start == from;
                let found = || Some((total, cells(term, &text, range.clone())));
                match direction {
                    Direction::Up => {
                        if start < from || here {
                            next = found();
                        }
                        round = found();
                    }
                    Direction::Down => {
                        if next.is_none() && (start > from || here) {
                            next = found();
                        }
                        if round.is_none() {
                            round = found();
                        }
                    }
                }
            }
        }
        match next.or(round) {
            Some((current, place)) => (Found { total, current }, Some(place)),
            None => (Found::default(), None),
        }
    }

    /// How many matches there are, and which of them starts at `current`. Reads the whole history.
    pub fn count<T>(&self, term: &Term<T>, lines: Lines, current: Option<Point>) -> Found {
        let (mut found, mut text) = (Found::default(), Text::default());
        let mut line = term.topmost_line();
        while line <= term.bottommost_line() {
            line = self.read(&mut text, term, lines, line, term.bottommost_line());
            for range in self.matches(&text.chars) {
                found.total += 1;
                if current == Some(text.point(range.start)) {
                    found.current = found.total;
                }
            }
        }
        found
    }

    fn matches<'a>(&'a self, text: &'a [char]) -> impl Iterator<Item = Range<usize>> + 'a {
        let (first, rest) = (self.needle[0], &self.needle[1..]);
        let mut at = 0;
        std::iter::from_fn(move || {
            loop {
                at += text.get(at..)?.iter().position(|char| *char == first)?;
                let start = at;
                if text[start + 1..].starts_with(rest) {
                    at = start + self.needle.len();
                    return Some(start..at);
                }
                at += 1;
            }
        })
    }
}

/// First and last cell of a piece of text.
fn cells<T>(term: &Term<T>, text: &Text, range: Range<usize>) -> (Point, Point) {
    let (start, mut end) = (text.point(range.start), text.point(range.end - 1));
    if term.grid()[end].flags.contains(Flags::WIDE_CHAR) {
        end.column = (end.column + 1).min(term.last_column());
    }
    (start, end)
}

/// Upper and lower case alike. One character stays one character.
fn fold(char: char) -> char {
    if char.is_ascii() {
        char.to_ascii_lowercase()
    } else {
        char.to_lowercase().next().unwrap_or(char)
    }
}
