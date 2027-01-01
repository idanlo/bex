//! One line of text with a caret, a selection and an undo list. No drawing and no GPUI, so that it can be tested alone.
//!
//! All offsets are bytes and always lie between two characters as the person sees them, never inside an emoji or between
//! a letter and its accent. The platform's input methods count UTF-16 units; the conversions are at the end.

use std::ops::Range;

use gpui::SharedString;
use unicode_segmentation::UnicodeSegmentation as _;

/// How many steps can be undone.
const UNDO_LIMIT: usize = 200;

/// What made a change. Changes of the same kind right after each other are undone together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edit {
    /// Typed letters, up to the end of a word.
    Type,
    /// Backspace, held down or pressed again and again.
    DeleteBack,
    /// The same with Delete.
    DeleteForward,
    /// Everything that is one step by itself: paste, cut, a word deleted, a value set from outside.
    Whole,
}

#[derive(Clone, Debug)]
struct Step {
    text: SharedString,
    anchor: usize,
    caret: usize,
}

/// Where words end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Words {
    /// At signs and at spaces. In a path every backslash and dot ends a word, so that Ctrl+Backspace takes one folder at
    /// a time.
    #[default]
    Signs,
    /// Behind spaces and hyphens only, as in File Explorer's own box over a name: `My ` `report-` `final_v2 ` `(3).tar`.
    Names,
}

#[derive(Default)]
pub(super) struct Buffer {
    pub(super) words: Words,
    text: SharedString,
    /// Where the selection began. It is the caret's place when nothing is selected.
    anchor: usize,
    caret: usize,
    /// The part an input method is still composing.
    marked: Option<Range<usize>>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The kind of the last change and where it left the caret.
    last: Option<(Edit, usize)>,
}

impl Buffer {
    pub(super) fn text(&self) -> &SharedString {
        &self.text
    }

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

    pub(super) fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    pub(super) fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub(super) fn unmark(&mut self) {
        self.marked = None;
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Starts over with `text` and the caret at its end. There is nothing to undo afterwards.
    pub(super) fn reset(&mut self, text: SharedString) {
        let end = text.len();
        *self = Self {
            text,
            anchor: end,
            caret: end,
            words: self.words,
            ..Self::default()
        };
    }

    /// Selects a range, with the caret at its end. Offsets outside the text or inside a character are moved back.
    pub(super) fn select(&mut self, range: Range<usize>) {
        self.anchor = self.snap(range.start);
        self.caret = self.snap(range.end);
        self.last = None;
    }

    /// Moves the caret, and leaves the other end of the selection where it is when `extend` is set.
    pub(super) fn move_to(&mut self, offset: usize, extend: bool) {
        self.caret = self.snap(offset);
        if !extend {
            self.anchor = self.caret;
        }
        self.last = None;
    }

    /// Puts `new` in place of `range`, with the caret after it. Returns whether that changed anything.
    pub(super) fn replace(&mut self, range: Range<usize>, new: &str, edit: Edit) -> bool {
        let range = self.snap(range.start)..self.snap(range.end);
        if range.is_empty() && new.is_empty() {
            return false;
        }
        // A composition is one step from its first letter on, whatever the input method tries in between.
        if self.marked.is_none() && !self.continues(&range, new, edit) {
            self.remember();
        }
        self.redo.clear();
        self.text = [&self.text[..range.start], new, &self.text[range.end..]]
            .concat()
            .into();
        self.caret = range.start + new.len();
        self.anchor = self.caret;
        self.marked = None;
        self.last = Some((edit, self.caret));
        true
    }

    /// Shows `new` as text an input method is still working on. `selected` is relative to it.
    pub(super) fn compose(&mut self, range: Range<usize>, new: &str, selected: Range<usize>) {
        let start = self.snap(range.start);
        self.replace(range, new, Edit::Type);
        if !new.is_empty() {
            self.marked = Some(start..start + new.len());
        }
        self.anchor = self.snap(start + selected.start);
        self.caret = self.snap(start + selected.end);
    }

    /// Goes back one step. Returns whether there was one.
    pub(super) fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop() else {
            return false;
        };
        let now = self.step();
        self.redo.push(now);
        self.restore(step);
        true
    }

    /// Takes the last undo back. Returns whether there was one.
    pub(super) fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        let now = self.step();
        self.undo.push(now);
        self.restore(step);
        true
    }

    fn step(&self) -> Step {
        Step {
            text: self.text.clone(),
            anchor: self.anchor,
            caret: self.caret,
        }
    }

    fn remember(&mut self) {
        if self.undo.len() == UNDO_LIMIT {
            self.undo.remove(0);
        }
        let step = self.step();
        self.undo.push(step);
    }

    fn restore(&mut self, step: Step) {
        self.text = step.text;
        self.anchor = step.anchor;
        self.caret = step.caret;
        self.marked = None;
        self.last = None;
    }

    /// Whether this change belongs to the same step as the one before it.
    fn continues(&self, range: &Range<usize>, new: &str, edit: Edit) -> bool {
        let Some((last, place)) = self.last else {
            return false;
        };
        if last != edit || self.undo.is_empty() {
            return false;
        }
        match edit {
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

    /// The nearest place at or before `offset` where a caret can be.
    fn snap(&self, offset: usize) -> usize {
        if offset >= self.text.len() {
            return self.text.len();
        }
        self.text
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .take_while(|index| *index <= offset)
            .last()
            .unwrap_or(0)
    }

    pub(super) fn previous(&self, offset: usize) -> usize {
        self.text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    pub(super) fn next(&self, offset: usize) -> usize {
        self.text[offset..]
            .graphemes(true)
            .next()
            .map_or(self.text.len(), |grapheme| offset + grapheme.len())
    }

    /// The start of the word before `offset`, as Ctrl+Left finds it.
    pub(super) fn previous_word(&self, offset: usize) -> usize {
        if self.words == Words::Names {
            let before = self.text[..offset].trim_end_matches(ends_name_word);
            return before
                .char_indices()
                .rfind(|(_, c)| ends_name_word(*c))
                .map_or(0, |(index, c)| index + c.len_utf8());
        }
        let mut characters = self.text[..offset].char_indices().rev().peekable();
        let mut start = offset;
        while let Some((index, _)) = characters.next_if(|(_, c)| c.is_whitespace()) {
            start = index;
        }
        if let Some((_, first)) = characters.peek().copied() {
            while let Some((index, _)) = characters.next_if(|(_, c)| class(*c) == class(first)) {
                start = index;
            }
        }
        self.snap(start)
    }

    /// The start of the word after `offset`, as Ctrl+Right finds it.
    pub(super) fn next_word(&self, offset: usize) -> usize {
        if self.words == Words::Names {
            let after = self.text[offset..]
                .trim_start_matches(|c| !ends_name_word(c))
                .trim_start_matches(ends_name_word);
            return self.text.len() - after.len();
        }
        let mut characters = self.text[offset..].chars().peekable();
        let mut end = offset;
        if let Some(first) = characters.peek().copied().filter(|c| !c.is_whitespace()) {
            while let Some(c) = characters.next_if(|c| class(*c) == class(first)) {
                end += c.len_utf8();
            }
        }
        while let Some(c) = characters.next_if(|c| c.is_whitespace()) {
            end += c.len_utf8();
        }
        end
    }

    /// The word a double click at `offset` selects: letters, a run of signs, or the space between them.
    pub(super) fn word_at(&self, offset: usize) -> Range<usize> {
        let offset = self.snap(offset);
        if self.words == Words::Names {
            let end = self.next_word(offset);
            return self.previous_word(end)..end;
        }
        // A click behind the last letter means the last word.
        let Some(hit) = self.text[offset..]
            .chars()
            .next()
            .or_else(|| self.text.chars().next_back())
        else {
            return 0..0;
        };
        let same = |c: &char| class(*c) == class(hit);
        let before: usize = self.text[..offset]
            .chars()
            .rev()
            .take_while(same)
            .map(char::len_utf8)
            .sum();
        let after: usize = self.text[offset..]
            .chars()
            .take_while(same)
            .map(char::len_utf8)
            .sum();
        offset - before..offset + after
    }

    pub(super) fn to_utf16(&self, offset: usize) -> usize {
        self.text[..self.snap(offset)].encode_utf16().count()
    }

    pub(super) fn byte_of_utf16(&self, offset: usize) -> usize {
        let mut units = 0;
        for (index, c) in self.text.char_indices() {
            if units >= offset {
                return index;
            }
            units += c.len_utf16();
        }
        self.text.len()
    }

    pub(super) fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    pub(super) fn bytes_of_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.byte_of_utf16(range.start)..self.byte_of_utf16(range.end)
    }
}

#[derive(PartialEq, Eq)]
pub(crate) enum Class {
    Space,
    Word,
    Sign,
}

fn ends_name_word(c: char) -> bool {
    c.is_whitespace() || c == '-'
}

pub(crate) fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' || !c.is_ascii() {
        Class::Word
    } else {
        Class::Sign
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &'static str) -> Buffer {
        let mut buffer = Buffer::default();
        buffer.reset(text.into());
        buffer
    }

    fn type_text(buffer: &mut Buffer, text: &str) {
        for c in text.chars() {
            let selection = buffer.selection();
            buffer.replace(selection, c.encode_utf8(&mut [0; 4]), Edit::Type);
        }
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut field = buffer("report.pdf");
        field.select(0..6);
        type_text(&mut field, "invoice");
        assert_eq!(field.text().as_ref(), "invoice.pdf");
        assert_eq!(field.caret(), 7);
        assert!(field.selection().is_empty());
    }

    #[test]
    fn undo_goes_back_a_word_at_a_time() {
        let mut field = buffer("");
        type_text(&mut field, "new folder");
        assert!(field.undo());
        assert_eq!(field.text().as_ref(), "new ");
        assert!(field.undo());
        assert_eq!(field.text().as_ref(), "");
        assert!(!field.undo());
        assert!(field.redo());
        assert!(field.redo());
        assert_eq!(field.text().as_ref(), "new folder");
        assert!(!field.redo());
    }

    #[test]
    fn moving_the_caret_ends_an_undo_step() {
        let mut field = buffer("");
        type_text(&mut field, "ab");
        field.move_to(0, false);
        type_text(&mut field, "c");
        assert_eq!(field.text().as_ref(), "cab");
        field.undo();
        assert_eq!(field.text().as_ref(), "ab");
    }

    #[test]
    fn held_backspace_is_one_step() {
        let mut field = buffer("report");
        for _ in 0..3 {
            let end = field.caret();
            let start = field.previous(end);
            field.replace(start..end, "", Edit::DeleteBack);
        }
        assert_eq!(field.text().as_ref(), "rep");
        field.undo();
        assert_eq!(field.text().as_ref(), "report");
        assert!(!field.can_undo());
        assert!(field.can_redo());
    }

    #[test]
    fn words_in_a_path_are_its_folders() {
        let text = r"C:\Users\me\My Documents\file.txt";
        let field = buffer(r"C:\Users\me\My Documents\file.txt");
        let mut stops = Vec::new();
        let mut at = text.len();
        while at > 0 {
            at = field.previous_word(at);
            stops.push(&text[at..]);
        }
        assert_eq!(
            &stops[..6],
            [
                "txt",
                ".txt",
                "file.txt",
                r"\file.txt",
                r"Documents\file.txt",
                r"My Documents\file.txt",
            ]
        );
        assert_eq!(field.next_word(0), 1);
        assert_eq!(field.next_word(1), 3);
        let space = text.find("Documents").unwrap_or_default();
        assert_eq!(field.next_word(space - 3), space);
        assert_eq!(&text[field.word_at(5)], "Users");
        assert_eq!(&text[field.word_at(text.len())], "txt");
        assert_eq!(buffer("").word_at(3), 0..0);
    }

    #[test]
    fn words_in_a_name_end_where_explorer_ends_them() {
        // Every stop here was read from File Explorer's own box over this name.
        let mut field = buffer("My report-final_v2 (3).tar");
        field.words = Words::Names;
        let end = field.text().len();
        let forward: Vec<_> =
            std::iter::successors(Some(0), |at| (*at < end).then(|| field.next_word(*at)))
                .collect();
        assert_eq!(forward, [0, 3, 10, 19, 26]);
        let back: Vec<_> =
            std::iter::successors(Some(end), |at| (*at > 0).then(|| field.previous_word(*at)))
                .collect();
        assert_eq!(back, [26, 19, 10, 3, 0]);
        assert_eq!(
            field.word_at(5),
            3..10,
            "a double click takes the hyphen too"
        );
        assert_eq!(field.word_at(3), 3..10);
        assert_eq!(field.word_at(2), 0..3, "on the space");
        assert_eq!(field.word_at(0), 0..3);
        assert_eq!(field.word_at(end), 19..26);
        field.reset("".into());
        assert_eq!(field.word_at(0), 0..0);
        field.reset("שלום a".into());
        assert_eq!(field.word_at(3), 0..9);
        assert_eq!(field.word_at(9), 9..10, "the rule outlives the text");
    }

    #[test]
    fn the_caret_never_stops_inside_what_looks_like_one_letter() {
        // A family emoji of 25 bytes and an e with a combining accent.
        let text = "a👨‍👩‍👧‍👦e\u{301}z";
        let field = buffer("a👨‍👩‍👧‍👦e\u{301}z");
        let family = field.next(1);
        assert_eq!(&text[1..family], "👨‍👩‍👧‍👦");
        assert_eq!(&text[family..field.next(family)], "e\u{301}");
        assert_eq!(field.previous(family), 1);
        let mut field = field;
        field.move_to(5, false);
        assert_eq!(field.caret(), 1);
    }

    #[test]
    fn offsets_convert_to_and_byte_of_utf16() {
        let field = buffer("a😀ש");
        for (byte, unit) in [(0, 0), (1, 1), (5, 3), (7, 4)] {
            assert_eq!(field.to_utf16(byte), unit);
            assert_eq!(field.byte_of_utf16(unit), byte);
        }
        // Between the halves of a surrogate pair, and past the end: no panic, a usable place.
        assert_eq!(field.byte_of_utf16(2), 5);
        assert_eq!(field.byte_of_utf16(99), 7);
    }

    #[test]
    fn a_composition_is_one_undo_step() {
        let mut field = buffer("x");
        field.compose(1..1, "n", 1..1);
        assert_eq!(field.marked(), Some(1..2));
        field.compose(1..2, "に", 3..3);
        assert_eq!(field.text().as_ref(), "xに");
        let marked = field.marked().unwrap_or_default();
        field.replace(marked, "日", Edit::Type);
        assert_eq!(field.text().as_ref(), "x日");
        assert_eq!(field.marked(), None);
        field.undo();
        assert_eq!(field.text().as_ref(), "x");
    }

    #[test]
    fn offsets_from_outside_never_panic() {
        let mut field = buffer("é");
        field.select(1..99);
        assert_eq!(field.selection(), 0..2);
        assert!(!field.replace(0..0, "", Edit::Whole));
        assert!(field.replace(1..99, "a", Edit::Whole));
        assert_eq!(field.text().as_ref(), "a");
    }
}
