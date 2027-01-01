//! A text of many lines with a caret, a selection and an undo list. No drawing and no GPUI, so that it can be tested alone.
//!
//! The text is one string, with the line ends that the file has. Putting a letter into the middle of a megabyte moves half of
//! it, which takes some hundredths of a millisecond; anything cleverer would cost more in memory and in mistakes. Beside it
//! are two lists: where each line begins, and where each row of the screen does. An edit looks only at the lines it touches.
//!
//! All offsets are bytes.

use std::{borrow::Cow, collections::VecDeque, ops::Range};

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation as _};

use super::breaks::Breaks;
use crate::controls::text_field::class;

/// What the undo list may hold in memory. The newest step is kept whatever its size.
const MOST_UNDO: usize = 8 << 20;

/// A text never gets longer than this, and whoever pastes more is told. Nobody does by intention.
pub(super) const LONGEST: usize = 32 << 20;

/// What made a change. Changes of the same kind right after each other are undone together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    /// Typed letters, up to the end of a word.
    Type,
    /// Backspace, held down or pressed again and again.
    DeleteBack,
    /// The same with Delete.
    DeleteForward,
    /// Everything that is one step by itself: paste, cut, a new line.
    Whole,
}

/// One change, both ways.
#[derive(Debug)]
struct Step {
    /// Names the text as it is after this step.
    id: u64,
    at: usize,
    removed: String,
    inserted: String,
    /// The selection before and after: where it began, and the caret.
    before: (usize, usize),
    after: (usize, usize),
}

impl Step {
    fn size(&self) -> usize {
        size_of::<Self>() + self.removed.len() + self.inserted.len()
    }
}

/// The text of a [`TextArea`](super::TextArea). Making one looks at every byte once, so it is made on another thread.
pub struct TextDocument {
    text: String,
    /// Where each line begins. There is always one.
    lines: Vec<u32>,
    /// Where each row begins: every line, and the places where one is broken.
    rows: Vec<u32>,
    /// The byte that ends a line: a line feed, or a carriage return in files of old Macs, which have nothing else.
    pub(super) end: u8,
    /// Where the selection began. It is the caret's place when nothing is selected.
    anchor: usize,
    caret: usize,
    /// The caret is where a line is broken, and shows at the end of the row before and not at the start of the next.
    at_row_end: bool,
    /// The part an input method is still composing.
    marked: Option<Range<usize>>,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// What the undo list holds.
    held: usize,
    /// The name of the text before the oldest step that can be undone.
    oldest: u64,
    next: u64,
    /// The kind of the last change and where it left the caret.
    last: Option<(Edit, usize)>,
}

impl TextDocument {
    /// A text as it is in a file, without a byte order mark.
    pub fn new(text: String) -> Self {
        let bytes = text.as_bytes();
        let end = match bytes.contains(&b'\r') && !bytes.contains(&b'\n') {
            true => b'\r',
            false => b'\n',
        };
        let starts = || ends(&text, end).map(|at| at as u32);
        let lines: Vec<u32> = std::iter::once(0).chain(starts()).collect();
        Self {
            rows: lines.clone(),
            lines,
            end,
            text,
            anchor: 0,
            caret: 0,
            at_row_end: false,
            marked: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            held: 0,
            oldest: 0,
            next: 1,
            last: None,
        }
    }

    /// All of the text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether it is another text than at first. Undoing everything makes it the old one again.
    pub fn is_changed(&self) -> bool {
        self.undo.back().map_or(self.oldest, |step| step.id) != 0
    }

    /// How many lines there are.
    pub fn lines(&self) -> usize {
        self.lines.len()
    }

    // --- Lines and rows ---

    pub(super) fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// The line that the letter at this byte is in, counted from 0.
    pub fn line_of(&self, offset: usize) -> usize {
        self.lines
            .partition_point(|start| *start as usize <= offset)
            - 1
    }

    /// The bytes of a line, without its end.
    pub(super) fn line(&self, line: usize) -> Range<usize> {
        let whole = self.whole_line(line);
        whole.start..whole.end - self.end_of(&whole).len()
    }

    /// The bytes of a line with its end.
    pub(super) fn whole_line(&self, line: usize) -> Range<usize> {
        let end = self.lines.get(line + 1);
        self.lines[line] as usize..end.map_or(self.text.len(), |end| *end as usize)
    }

    /// How a line ends. Empty for the last one.
    fn end_of(&self, whole: &Range<usize>) -> &str {
        let line = &self.text[whole.clone()];
        if !line.as_bytes().ends_with(&[self.end]) {
            return "";
        }
        match line.ends_with("\r\n") {
            true => "\r\n",
            false => &line[line.len() - 1..],
        }
    }

    /// The row that an offset is in. Where a line is broken that is the row after it.
    pub(super) fn row_of(&self, offset: usize) -> usize {
        self.rows.partition_point(|start| *start as usize <= offset) - 1
    }

    /// The row that the caret is drawn in.
    pub(super) fn caret_row(&self) -> usize {
        let row = self.row_of(self.caret);
        match self.at_row_end && self.goes_on(row) && self.rows[row] as usize == self.caret {
            true => row - 1,
            false => row,
        }
    }

    /// Whether a row is not the first of its line.
    pub(super) fn goes_on(&self, row: usize) -> bool {
        let start = self.rows[row];
        self.lines.binary_search(&start).is_err()
    }

    /// The bytes that a row shows, and whether its line ends there.
    pub(super) fn row(&self, row: usize) -> (Range<usize>, bool) {
        let start = self.rows[row] as usize;
        let line = self.line_of(start);
        match self.rows.get(row + 1) {
            Some(next) if self.goes_on(row + 1) => (start..*next as usize, false),
            _ => (start..self.line(line).end, true),
        }
    }

    /// Breaks all lines anew: the width is another one, or the letters are.
    pub(super) fn break_all(&mut self, breaks: &mut Breaks) {
        let mut rows = Vec::with_capacity(self.rows.len().max(self.lines.len()));
        for line in 0..self.lines.len() {
            self.break_line(line, breaks, &mut rows);
        }
        self.rows = rows;
    }

    fn break_line(&self, line: usize, breaks: &mut Breaks, rows: &mut Vec<u32>) {
        let bytes = self.line(line);
        rows.push(bytes.start as u32);
        breaks.find(&self.text[bytes.clone()], 0, |at| {
            rows.push((bytes.start + at) as u32);
            true
        });
    }

    // --- The selection ---

    pub(super) fn caret(&self) -> usize {
        self.caret
    }

    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    /// Whether the caret is at the start of the selection.
    pub(super) fn reversed(&self) -> bool {
        self.caret < self.anchor
    }

    pub(super) fn anchor(&self) -> usize {
        self.anchor
    }

    /// Selects a range, with the caret at its end.
    pub(super) fn select(&mut self, from: usize, to: usize) {
        self.anchor = self.snap(from);
        self.move_to(to, true);
    }

    /// Moves the caret, and leaves the other end of the selection where it is when `extend` is set.
    pub(super) fn move_to(&mut self, offset: usize, extend: bool) {
        self.caret = self.snap(offset);
        if !extend {
            self.anchor = self.caret;
        }
        self.at_row_end = false;
        self.last = None;
    }

    /// After a move to where a line is broken: the caret belongs to the end of the row before.
    pub(super) fn stay_at_row_end(&mut self) {
        self.at_row_end = true;
    }

    /// The nearest place at or before `offset` that is not inside a letter or a line end.
    fn snap(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.line(self.line_of(offset));
        offset.min(line.end)
    }

    pub(super) fn previous(&self, offset: usize) -> usize {
        let line = self.line_of(offset);
        let start = self.lines[line] as usize;
        if offset <= start {
            return line.checked_sub(1).map_or(0, |line| self.line(line).end);
        }
        let before = self.text[start..offset].grapheme_indices(true).next_back();
        before.map_or(start, |(at, _)| start + at)
    }

    pub(super) fn next(&self, offset: usize) -> usize {
        let line = self.line_of(offset);
        let bytes = self.line(line);
        if offset >= bytes.end {
            return self.whole_line(line).end;
        }
        let letter = self.text[offset..bytes.end].graphemes(true).next();
        offset + letter.map_or(0, str::len)
    }

    /// The start of the word before `offset`, as Ctrl+Left finds it.
    pub(super) fn previous_word(&self, offset: usize) -> usize {
        let before = self.text[..offset].trim_end();
        let Some(last) = before.chars().next_back() else {
            return 0;
        };
        let word = before.trim_end_matches(|c: char| class(c) == class(last));
        self.snap(word.len())
    }

    /// The start of the word after `offset`, as Ctrl+Right finds it.
    pub(super) fn next_word(&self, offset: usize) -> usize {
        let after = &self.text[offset..];
        let word = match after.chars().next().filter(|c| !c.is_whitespace()) {
            Some(first) => after.trim_start_matches(|c: char| class(c) == class(first)),
            None => after,
        };
        self.text.len() - word.trim_start().len()
    }

    /// The word a double click at `offset` selects: letters, a run of signs, or the space between them.
    pub(super) fn word_at(&self, offset: usize) -> Range<usize> {
        let line = self.line(self.line_of(offset));
        let offset = self.snap(offset);
        let (before, after) = (&self.text[line.start..offset], &self.text[offset..line.end]);
        // A click behind the last letter means the last word.
        let hit = after.chars().next().or_else(|| before.chars().next_back());
        let Some(hit) = hit else {
            return offset..offset;
        };
        let same = |c: char| class(c) == class(hit);
        let start = line.start + before.trim_end_matches(same).len();
        start..line.end - after.trim_start_matches(same).len()
    }

    // --- Changes ---

    pub(super) fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub(super) fn unmark(&mut self) {
        self.marked = None;
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// The line end that belongs at a place: that of its own line, or of the one before.
    pub(super) fn line_break(&self, offset: usize) -> &'static str {
        let line = self.line_of(offset);
        let of = |line: usize| self.end_of(&self.whole_line(line));
        let found = match (of(line), line.checked_sub(1)) {
            ("", Some(before)) => of(before),
            (found, _) => found,
        };
        match found {
            "\n" => "\n",
            "\r" => "\r",
            _ => "\r\n",
        }
    }

    /// Puts `new` in place of `range`, with the caret after it. Its lines end as those around it do. Returns whether that
    /// changed anything, or `None` if the text would become too long.
    pub(super) fn replace(
        &mut self,
        range: Range<usize>,
        new: &str,
        edit: Edit,
        breaks: &mut Breaks,
    ) -> Option<bool> {
        let range = self.letters(range);
        let new = with_ends(new, self.line_break(range.start));
        if range.is_empty() && new.is_empty() {
            return Some(false);
        }
        if self.text.len() - range.len() + new.len() > LONGEST {
            return None;
        }
        let before = (self.anchor, self.caret);
        // A composition is one step from its first letter on, whatever the input method tries in between.
        let joins = self.marked.is_some() || self.continues(&range, &new, edit);
        let (removed, at, len) = (self.text[range.clone()].to_owned(), range.start, new.len());
        self.splice(range.clone(), &new, breaks);
        self.caret = at + len;
        self.anchor = self.caret;
        self.at_row_end = false;
        self.marked = None;
        self.last = Some((edit, self.caret));
        self.redo.clear();
        let after = (self.anchor, self.caret);
        if !(joins && self.join(&range, &removed, &new, after)) {
            self.remember(Step {
                id: 0,
                at,
                removed,
                inserted: new.into_owned(),
                before,
                after,
            });
        }
        Some(true)
    }

    /// Takes a change into the step before it. `false` if it doesn't fit there.
    fn join(
        &mut self,
        range: &Range<usize>,
        removed: &str,
        new: &str,
        after: (usize, usize),
    ) -> bool {
        let Some(step) = self.undo.back_mut() else {
            return false;
        };
        let size = step.size();
        let inside = step.at..step.at + step.inserted.len();
        if step.inserted.is_empty() && new.is_empty() && range.end == step.at {
            step.removed.insert_str(0, removed);
            step.at = range.start;
        } else if step.inserted.is_empty() && new.is_empty() && range.start == step.at {
            step.removed.push_str(removed);
        } else if inside.start <= range.start && range.end <= inside.end {
            let part = range.start - step.at..range.end - step.at;
            step.inserted.replace_range(part, new);
        } else {
            return false;
        }
        step.after = after;
        // Another text than the one that had this name.
        step.id = self.next;
        self.next += 1;
        self.held = self.held + step.size() - size;
        true
    }

    fn remember(&mut self, mut step: Step) {
        step.id = self.next;
        self.next += 1;
        self.held += step.size();
        self.undo.push_back(step);
        while self.held > MOST_UNDO && self.undo.len() > 1 {
            if let Some(oldest) = self.undo.pop_front() {
                self.held -= oldest.size();
                self.oldest = oldest.id;
            }
        }
    }

    /// Shows `new` as text an input method is still working on. `selected` is relative to it.
    pub(super) fn compose(
        &mut self,
        range: Range<usize>,
        new: &str,
        selected: Range<usize>,
        breaks: &mut Breaks,
    ) {
        let start = self.letters(range.clone()).start;
        self.replace(range, new, Edit::Type, breaks);
        if !new.is_empty() {
            self.marked = Some(start..start + new.len());
        }
        self.anchor = self.snap(start + selected.start);
        self.caret = self.snap(start + selected.end);
    }

    /// Goes back one step. Returns whether there was one.
    pub(super) fn undo(&mut self, breaks: &mut Breaks) -> bool {
        let Some(step) = self.undo.pop_back() else {
            return false;
        };
        self.held -= step.size();
        self.splice(
            step.at..step.at + step.inserted.len(),
            &step.removed,
            breaks,
        );
        self.settle(step.before);
        self.redo.push(step);
        true
    }

    /// Takes the last undo back. Returns whether there was one.
    pub(super) fn redo(&mut self, breaks: &mut Breaks) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        self.splice(
            step.at..step.at + step.removed.len(),
            &step.inserted,
            breaks,
        );
        self.settle(step.after);
        self.held += step.size();
        self.undo.push_back(step);
        true
    }

    fn settle(&mut self, (anchor, caret): (usize, usize)) {
        (self.anchor, self.caret) = (anchor, caret);
        self.at_row_end = false;
        self.marked = None;
        self.last = None;
    }

    /// Whether this change belongs to the same step as the one before it.
    fn continues(&self, range: &Range<usize>, new: &str, edit: Edit) -> bool {
        let Some((last, place)) = self.last.filter(|(last, _)| *last == edit) else {
            return false;
        };
        match last {
            Edit::Type => {
                let before = self.text[..range.start].chars().next_back();
                let ends_word = before.is_some_and(char::is_whitespace)
                    && !new.starts_with(char::is_whitespace);
                range.is_empty() && range.start == place && !ends_word
            }
            Edit::DeleteBack => range.end == place,
            Edit::DeleteForward => range.start == place,
            Edit::Whole => false,
        }
    }

    /// The same range without half a letter at its ends.
    fn letters(&self, range: Range<usize>) -> Range<usize> {
        let whole = |mut at: usize| {
            at = at.min(self.text.len());
            while !self.text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let start = whole(range.start);
        start..whole(range.end).max(start)
    }

    /// The change itself, in the text and in both lists.
    fn splice(&mut self, range: Range<usize>, new: &str, breaks: &mut Breaks) {
        let (first, last) = (self.line_of(range.start), self.line_of(range.end));
        let old_line = self.lines[first] as usize;
        let after_last = self.lines.get(last + 1).copied();
        let (from, to) = (range.start, range.end);
        self.text.replace_range(range, new);
        let moved = |at: &mut u32| *at = (*at as usize - to + from + new.len()) as u32;

        let added: Vec<u32> = ends(new, self.end).map(|at| (from + at) as u32).collect();
        let count = added.len();
        self.lines.splice(first + 1..last + 1, added);
        self.lines[first + 1 + count..].iter_mut().for_each(moved);

        // Inside one long line, the rows before the change stay, and those after it as soon as they begin where they did.
        let first_row = self.row_of_start(old_line);
        let after_rows = after_last.map_or(self.rows.len(), |at| self.row_of_start(at as usize));
        let (mut keep, mut resume) = (first_row, after_rows);
        let mut rows = Vec::new();
        let line = self.line(first);
        if first == last && count == 0 && after_rows - first_row > 2 && breaks.breaks(line.len()) {
            let touched = self.rows[first_row..after_rows]
                .partition_point(|start| *start as usize <= from)
                .saturating_sub(1);
            // A word may fit in the row before now.
            keep = first_row + touched.saturating_sub(2);
            let start = self.rows[keep] as usize;
            rows.push(start as u32);
            let old = &self.rows[keep..after_rows];
            breaks.find(&self.text[line.clone()], start - line.start, |at| {
                let at = line.start + at;
                if at >= from + new.len() {
                    let was = (at - new.len() - from + to) as u32;
                    if was as usize > to
                        && let Ok(same) = old.binary_search(&was)
                    {
                        resume = keep + same;
                        return false;
                    }
                }
                rows.push(at as u32);
                true
            });
        } else {
            for line in first..=first + count {
                self.break_line(line, breaks, &mut rows);
            }
        }
        let count = rows.len();
        self.rows.splice(keep..resume, rows);
        self.rows[keep + count..].iter_mut().for_each(moved);
    }

    fn row_of_start(&self, start: usize) -> usize {
        self.rows.partition_point(|row| (*row as usize) < start)
    }

    // --- What the platform's input methods count in ---

    pub(super) fn to_utf16(&self, offset: usize) -> usize {
        let offset = self.letters(offset..offset).start;
        utf16_len(&self.text.as_bytes()[..offset])
    }

    pub(super) fn of_utf16(&self, units: usize) -> usize {
        const PART: usize = 4096;
        let (mut left, mut at) = (units, 0);
        for part in self.text.as_bytes().chunks(PART) {
            // A letter that is cut counts for the part where it begins, and no less.
            let here = utf16_len(part);
            if here > left {
                break;
            }
            left -= here;
            at += part.len();
        }
        at = self.letters(at..at).start;
        // The cut went through a letter, which was counted already.
        left = units.saturating_sub(utf16_len(&self.text.as_bytes()[..at]));
        for letter in self.text[at..].chars() {
            if left == 0 {
                break;
            }
            left = left.saturating_sub(letter.len_utf16());
            at += letter.len_utf8();
        }
        at
    }
}

/// Where the lines after the first one of a text begin.
fn ends(text: &str, end: u8) -> impl Iterator<Item = usize> + '_ {
    let ends = text.as_bytes().iter().enumerate();
    ends.filter(move |(_, byte)| **byte == end)
        .map(|(at, _)| at + 1)
}

/// The number of UTF-16 units. Made so that the compiler can do many bytes at a time: this is asked about a megabyte.
fn utf16_len(bytes: &[u8]) -> usize {
    bytes
        .chunks(255)
        .map(|part| {
            let units = part.iter().fold(0u8, |sum, byte| {
                sum.wrapping_add(u8::from((*byte as i8) >= -64))
            });
            let second = part
                .iter()
                .fold(0u8, |sum, byte| sum + u8::from(*byte >= 0xF0));
            usize::from(units) + usize::from(second)
        })
        .sum()
}

/// A text with all of its lines ending in the same way.
fn with_ends<'a>(text: &'a str, end: &str) -> Cow<'a, str> {
    if !text.contains(['\r', '\n']) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut letters = text.split_inclusive(['\r', '\n']).peekable();
    while let Some(part) = letters.next() {
        let line = part.trim_end_matches(['\r', '\n']);
        out.push_str(line);
        if line.len() < part.len() {
            if part.ends_with('\r') && letters.peek() == Some(&"\n") {
                letters.next();
            }
            out.push_str(end);
        }
    }
    Cow::Owned(out)
}

/// The same for the clipboard, where Windows' own programs expect it.
pub(super) fn for_clipboard(text: &str) -> Cow<'_, str> {
    with_ends(text, "\r\n")
}

/// The last place before `at` in a line where a letter ends, and after `start`. Otherwise the first one after it.
pub(super) fn cut_before(line: &str, start: usize, at: usize) -> usize {
    let mut cursor = GraphemeCursor::new(at, line.len(), true);
    if cursor.is_boundary(line, 0) == Ok(true) {
        return at;
    }
    match cursor.prev_boundary(line, 0) {
        Ok(Some(before)) if before > start => before,
        _ => {
            let mut cursor = GraphemeCursor::new(at, line.len(), true);
            match cursor.next_boundary(line, 0) {
                Ok(Some(after)) => after,
                _ => line.len(),
            }
        }
    }
}
