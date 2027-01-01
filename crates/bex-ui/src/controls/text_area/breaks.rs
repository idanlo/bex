//! Where a line goes on in the next row.
//!
//! The widths of the letters are added up instead of laying the text out: that is the same for a font with letters of one
//! width, near enough for all others, and a hundred times faster. Each letter is measured once.

use std::collections::HashMap;

use super::document::cut_before;

/// Tab stops, in letters.
pub(super) const TAB: usize = 4;

/// Longer lines are broken also in text whose lines go on to the right: laying one out takes time that grows with its length,
/// and there are files with one line of a megabyte. The preview cuts them at about this length.
const LONG: usize = 2_000;

/// So many spaces at the end of a row may have no room in it.
const HANGING: usize = 64;

pub(super) struct Breaks {
    /// What a row has room for.
    width: f32,
    /// All lines are broken at the edge, and not only the very long ones.
    wrap: bool,
    ascii: [f32; 128],
    widest: f32,
    others: HashMap<char, f32>,
    measure: Box<dyn Fn(char) -> f32>,
}

impl Breaks {
    pub fn new(width: f32, wrap: bool, measure: impl Fn(char) -> f32 + 'static) -> Self {
        let mut ascii = [0.; 128];
        for letter in ' '..='~' {
            ascii[letter as usize] = measure(letter);
        }
        Self {
            width,
            wrap,
            widest: ascii.iter().copied().fold(0., f32::max),
            ascii,
            others: HashMap::new(),
            measure: Box::new(measure),
        }
    }

    /// The same letters in another width.
    pub fn resize(&mut self, width: f32, wrap: bool) {
        (self.width, self.wrap) = (width, wrap);
    }

    /// Whether a line of so many bytes can have a break.
    pub fn breaks(&self, len: usize) -> bool {
        self.wrap || len > LONG
    }

    fn of(&mut self, letter: char) -> f32 {
        // Drawn as a sign.
        let letter = shown(letter).unwrap_or(letter);
        match self.ascii.get(letter as usize) {
            Some(width) => *width,
            None => *self
                .others
                .entry(letter)
                .or_insert_with(|| (self.measure)(letter)),
        }
    }

    /// Tells where the rows after the one at `from` begin, until `found` has heard enough.
    pub fn find(&mut self, line: &str, from: usize, mut found: impl FnMut(usize) -> bool) {
        if !self.breaks(line.len()) {
            return;
        }
        let rest = &line[from..];
        // Most lines fit, and this finds out without looking at their letters one by one.
        let longest = rest.len() + (TAB - 1) * rest.bytes().filter(|b| *b == b'\t').count();
        if longest as f32 * self.widest <= self.width && rest.bytes().all(|b| (9..127).contains(&b))
        {
            return;
        }
        let (mut start, mut at) = (from, from);
        let (mut reached, mut column, mut hanging) = (0., 0, 0);
        let mut after_word = None;
        while let Some(letter) = line[at..].chars().next() {
            let width = match letter {
                '\t' => (TAB - column % TAB) as f32 * self.ascii[b' ' as usize],
                letter => self.of(letter),
            };
            let is_space = letter.is_whitespace() && letter != '\u{A0}';
            if reached + width > self.width && at > start {
                hanging += usize::from(is_space);
                if !is_space || hanging > HANGING {
                    let word = after_word.filter(|_| !is_space);
                    let cut = word.unwrap_or_else(|| cut_before(line, start, at));
                    if cut >= line.len() || !found(cut) {
                        return;
                    }
                    (start, at) = (cut, cut);
                    (reached, column, hanging, after_word) = (0., 0, 0, None);
                    continue;
                }
            }
            reached += width;
            column += 1;
            at += letter.len_utf8();
            let next = || line[at..].chars().next();
            if is_space || is_east_asian(letter) && !next().is_some_and(closes) {
                after_word = Some(at);
            }
        }
    }
}

/// Chinese, Japanese and Korean have no spaces to break at.
fn is_east_asian(letter: char) -> bool {
    matches!(letter as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x2_0000..=0x3_FFFF)
}

/// What doesn't begin a row in those.
fn closes(letter: char) -> bool {
    "、。，．！？：；）］｝」』】〉》ー".contains(letter)
}

/// The sign for a letter that a text layout would drop or that would break its line.
pub(super) fn shown(letter: char) -> Option<char> {
    match letter {
        '\u{7F}' => Some('\u{2421}'),
        '\u{2028}' | '\u{2029}' => Some('\u{2424}'),
        letter if letter.is_ascii_control() && letter != '\t' => {
            char::from_u32(0x2400 + letter as u32)
        }
        letter if letter.is_control() && letter != '\t' => Some(char::REPLACEMENT_CHARACTER),
        _ => None,
    }
}
