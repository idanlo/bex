//! Where each letter of a drawn line is, and where the caret stands between them.
//!
//! GPUI says where a glyph begins on the screen, which is its left side whichever way the text runs. In Hebrew and Arabic
//! the caret before a letter stands on its right side, and one selection can cover several places on the screen when both
//! directions meet in one name.

use std::ops::Range;

use gpui::{LineLayout, Pixels, px};
use unicode_segmentation::UnicodeSegmentation as _;

/// What the person sees as one letter: an emoji, or a letter with its accents.
#[derive(Clone, Debug, PartialEq)]
struct Letter {
    bytes: Range<usize>,
    left: Pixels,
    right: Pixels,
    /// It is read from right to left.
    leftwards: bool,
}

impl Letter {
    /// The side where reading it begins.
    fn before(&self) -> Pixels {
        if self.leftwards {
            self.right
        } else {
            self.left
        }
    }

    fn after(&self) -> Pixels {
        if self.leftwards {
            self.left
        } else {
            self.right
        }
    }
}

/// The letters of one line, in the order of the text.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Letters {
    letters: Vec<Letter>,
    len: usize,
}

impl Letters {
    /// `line` was shaped from `text`, with `in_front` bytes before it that nobody sees.
    pub(crate) fn new(text: &str, line: &LineLayout, in_front: usize) -> Self {
        let glyphs = line
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .filter_map(|glyph| Some((glyph.index.checked_sub(in_front)?, glyph.position.x)));
        Self::from_glyphs(text, glyphs, line.width)
    }

    /// The letters `part` of `text`, which `line` was shaped from as a whole. `rtl`: the whole runs from right to left.
    pub(crate) fn of_part(text: &str, part: Range<usize>, rtl: bool, line: &LineLayout) -> Self {
        let glyphs = line.runs.iter().flat_map(|run| run.glyphs.iter());
        let glyphs = glyphs.map(|glyph| (glyph.index, glyph.position.x));
        Self::build(text, part, rtl, glyphs, line.width)
    }

    /// `glyphs` are byte offsets and left sides, from left to right.
    fn from_glyphs(
        text: &str,
        glyphs: impl Iterator<Item = (usize, Pixels)>,
        width: Pixels,
    ) -> Self {
        Self::build(text, 0..text.len(), false, glyphs, width)
    }

    fn build(
        text: &str,
        part: Range<usize>,
        rtl: bool,
        glyphs: impl Iterator<Item = (usize, Pixels)>,
        width: Pixels,
    ) -> Self {
        // One entry for each piece of text that is drawn as a whole, with both of its sides.
        let mut pieces: Vec<(usize, Pixels, Pixels)> = Vec::new();
        for (index, left) in glyphs {
            match pieces.last_mut() {
                Some((last, _, _)) if *last == index => {}
                last => {
                    if let Some((_, _, right)) = last {
                        *right = left;
                    }
                    pieces.push((index, left, width));
                }
            }
        }
        pieces.sort_by_key(|(index, _, _)| *index);

        let leftwards = directions(text, rtl);
        let mut letters: Vec<Letter> = Vec::new();
        // How many letters share the last piece: a ligature is one drawing of several.
        let mut sharing = 0;
        let whole = part.start;
        let text = text.get(part).unwrap_or_default();
        for (start, grapheme) in text.grapheme_indices(true) {
            let start = whole + start;
            let bytes = start..start + grapheme.len();
            let first = pieces.partition_point(|(index, _, _)| *index < bytes.start);
            let sides = pieces[first..]
                .iter()
                .take_while(|(index, _, _)| *index < bytes.end)
                .fold(None, |sides: Option<(Pixels, Pixels)>, (_, left, right)| {
                    Some(sides.map_or((*left, *right), |(l, r)| (l.min(*left), r.max(*right))))
                });
            let (left, right) = match sides {
                Some(sides) => {
                    sharing = 1;
                    sides
                }
                None => {
                    // Drawn together with the letters before it. They divide the room.
                    sharing += 1;
                    let group = letters.len().saturating_sub(sharing - 1);
                    let span = letters.get(group).map(|first| {
                        let last = &letters[letters.len() - 1];
                        (first.left.min(last.left), first.right.max(last.right))
                    });
                    divide(&mut letters[group..], span, sharing)
                }
            };
            letters.push(Letter {
                leftwards: leftwards.get(start).copied().unwrap_or(false),
                bytes: bytes.start - whole..bytes.end - whole,
                left,
                right,
            });
        }
        Self {
            letters,
            len: text.len(),
        }
    }

    /// Where the caret at `offset` stands: behind the letter before it.
    ///
    /// Between a Latin and a Hebrew letter there are two places that are both at `offset`. Windows takes the one behind
    /// the letter that was just typed or passed, and so does this.
    pub(crate) fn caret(&self, offset: usize) -> Pixels {
        let passed = self
            .letters
            .partition_point(|letter| letter.bytes.end <= offset);
        match (passed.checked_sub(1), self.letters.first()) {
            (Some(last), _) => self.letters[last].after(),
            (None, Some(first)) => first.before(),
            (None, None) => px(0.),
        }
    }

    /// The place between two letters that is nearest to `x`.
    pub(crate) fn nearest(&self, x: Pixels) -> usize {
        // The letter under x, or the one closest to it: the line may be shorter than the field.
        let distance = |letter: &&Letter| {
            if x < letter.left {
                letter.left - x
            } else if x > letter.right {
                x - letter.right
            } else {
                px(0.)
            }
        };
        let hit = self
            .letters
            .iter()
            .filter(|letter| letter.right > letter.left)
            .min_by_key(distance);
        let Some(letter) = hit else {
            return self.len;
        };
        let in_right_half = x >= letter.left + (letter.right - letter.left) / 2.;
        if in_right_half == letter.leftwards {
            letter.bytes.start
        } else {
            letter.bytes.end
        }
    }

    /// The parts of the screen that a piece of the text covers, from left to right.
    pub(crate) fn cover(&self, bytes: &Range<usize>) -> Vec<Range<Pixels>> {
        let mut parts: Vec<Range<Pixels>> = self
            .letters
            .iter()
            .filter(|letter| letter.bytes.start < bytes.end && letter.bytes.end > bytes.start)
            .map(|letter| letter.left..letter.right)
            .collect();
        parts.sort_by_key(|part| part.start);
        let mut joined: Vec<Range<Pixels>> = Vec::new();
        for part in parts {
            match joined.last_mut() {
                // Less than a pixel is rounding, not a gap.
                Some(last) if part.start <= last.end + px(0.5) => last.end = last.end.max(part.end),
                _ => joined.push(part),
            }
        }
        joined
    }
}

/// Gives each of `sharing` letters an equal part of `span`. The first ones are in `letters`; the sides of the last one
/// are returned.
fn divide(
    letters: &mut [Letter],
    span: Option<(Pixels, Pixels)>,
    sharing: usize,
) -> (Pixels, Pixels) {
    let Some((left, right)) = span else {
        // The text begins with something that has no glyph.
        return (px(0.), px(0.));
    };
    let leftwards = letters.first().is_some_and(|letter| letter.leftwards);
    let part = (right - left) / sharing as f32;
    let sides = |index: usize| {
        let index = if leftwards {
            sharing - 1 - index
        } else {
            index
        };
        let start = left + part * index as f32;
        (start, start + part)
    };
    for (index, letter) in letters.iter_mut().enumerate() {
        (letter.left, letter.right) = sides(index);
    }
    sides(sharing - 1)
}

/// For each byte whether it is part of text that runs from right to left. Empty when nothing does. `rtl`: the line as a
/// whole runs from right to left.
fn directions(text: &str, rtl: bool) -> Vec<bool> {
    // Hebrew is the first script that runs leftwards, at U+0590, and nearly every name ends before it.
    if text.chars().all(|c| c < '\u{590}') {
        return Vec::new();
    }
    let level = match rtl {
        true => unicode_bidi::Level::rtl(),
        false => unicode_bidi::Level::ltr(),
    };
    let bidi = unicode_bidi::BidiInfo::new(text, Some(level));
    let mut leftwards = vec![false; text.len()];
    for paragraph in &bidi.paragraphs {
        for (byte, level) in bidi
            .reordered_levels(paragraph, paragraph.range.clone())
            .iter()
            .enumerate()
            .take(text.len())
        {
            if paragraph.range.contains(&byte) {
                leftwards[byte] = level.is_rtl();
            }
        }
    }
    leftwards
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every glyph is 10 px wide; `order` names the bytes they stand for, from left to right.
    fn letters(text: &str, order: &[usize]) -> Letters {
        let glyphs = order
            .iter()
            .enumerate()
            .map(|(place, index)| (*index, px(place as f32 * 10.)));
        Letters::from_glyphs(text, glyphs, px(order.len() as f32 * 10.))
    }

    #[test]
    fn latin_goes_from_left_to_right() {
        let line = letters("abc", &[0, 1, 2]);
        assert_eq!(
            [0, 1, 2, 3].map(|at| line.caret(at)),
            [0., 10., 20., 30.].map(px)
        );
        assert_eq!(line.nearest(px(-50.)), 0);
        assert_eq!(line.nearest(px(4.)), 0);
        assert_eq!(line.nearest(px(6.)), 1);
        assert_eq!(line.nearest(px(500.)), 3);
        assert_eq!(line.cover(&(1..3)), [px(10.)..px(30.)]);
        assert_eq!(line.cover(&(1..1)), []);
    }

    #[test]
    fn hebrew_goes_from_right_to_left() {
        // Two bytes for each letter.
        let line = letters("שלום", &[6, 4, 2, 0]);
        assert_eq!(
            [0, 2, 4, 6, 8].map(|at| line.caret(at)),
            [40., 30., 20., 10., 0.].map(px)
        );
        assert_eq!(line.nearest(px(38.)), 0);
        assert_eq!(line.nearest(px(1.)), 8);
        assert_eq!(line.nearest(px(-9.)), 8);
        assert_eq!(line.nearest(px(99.)), 0);
        assert_eq!(line.cover(&(0..4)), [px(20.)..px(40.)]);
    }

    #[test]
    fn a_selection_across_both_directions_is_in_two_places() {
        // "ab שלו" in a line that begins with Latin: a b _ ו ל ש
        let line = letters("ab שלו", &[0, 1, 2, 7, 5, 3]);
        assert_eq!(line.caret(0), px(0.));
        assert_eq!(line.caret(3), px(30.), "behind the space");
        assert_eq!(line.caret(5), px(50.), "behind the first Hebrew letter");
        assert_eq!(line.caret(9), px(30.), "behind the last one");
        assert_eq!(
            line.cover(&(1..5)),
            [px(10.)..px(30.), px(50.)..px(60.)],
            "b, the space and the first Hebrew letter"
        );
        assert_eq!(line.cover(&(0..9)), [px(0.)..px(60.)]);
    }

    #[test]
    fn a_hebrew_name_has_its_extension_at_the_right() {
        // "של.txt" as every name is drawn: ל ש . t x t
        let line = letters("של.txt", &[2, 0, 4, 5, 6, 7]);
        assert_eq!(line.caret(0), px(20.), "before the first Hebrew letter");
        assert_eq!(line.caret(2), px(10.));
        assert_eq!(line.caret(4), px(0.), "behind the last one");
        assert_eq!(line.caret(5), px(30.), "behind the dot");
        assert_eq!(line.caret(8), px(60.));
        assert_eq!(line.nearest(px(1.)), 4);
        assert_eq!(line.nearest(px(59.)), 8);
        assert_eq!(line.cover(&(0..4)), [px(0.)..px(20.)], "without extension");
        assert_eq!(line.cover(&(0..8)), [px(0.)..px(60.)]);
    }

    #[test]
    fn a_ligature_has_a_place_for_each_letter() {
        let line = letters("offal", &[0, 1, 4]);
        // o, then one drawing for "ffa", then l.
        assert_eq!(line.caret(1), px(10.));
        assert_eq!(line.caret(2), px(10. + 10. / 3.));
        assert_eq!(line.caret(4), px(20.));
        assert_eq!(line.nearest(px(11.)), 1);
        assert_eq!(line.nearest(px(14.)), 2);
    }

    #[test]
    fn accents_belong_to_their_letter() {
        // e with a combining accent that has a glyph of its own without a width of its own.
        let text = "e\u{301}x";
        let glyphs = [(0, px(0.)), (1, px(10.)), (3, px(10.))];
        let line = Letters::from_glyphs(text, glyphs.into_iter(), px(20.));
        assert_eq!(line.caret(0), px(0.));
        assert_eq!(line.caret(3), px(10.));
        assert_eq!(line.caret(4), px(20.));
        assert_eq!(line.nearest(px(9.)), 3);
    }

    #[test]
    fn text_without_glyphs_does_not_panic() {
        for text in ["", "a", "שלום", "\u{200e}"] {
            let line = Letters::from_glyphs(text, std::iter::empty(), px(0.));
            assert_eq!(line.caret(0), px(0.));
            assert_eq!(line.caret(99), px(0.));
            assert_eq!(line.nearest(px(5.)), text.len());
            line.cover(&(0..text.len()));
        }
    }
}
