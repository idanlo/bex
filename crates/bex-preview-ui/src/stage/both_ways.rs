//! Text with Hebrew or Arabic in it, which goes on in the next row where its room ends.
//!
//! GPUI shapes a paragraph as one line and cuts the picture of that from left to right. The end of a Hebrew paragraph is
//! at the left of the picture, so it would come first. Here the text is cut in the order in which it is read, and each row
//! is shaped by itself. Texts without such letters stay with GPUI's own `StyledText`.
//!
//! It works like [`bex_ui::Sentence`], which has one style and always runs from left to right.

use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Point, ShapedLine, SharedString, Style, TextAlign, TextRun, Window, px, size,
};
use icu_segmenter::LineSegmenter;
use unicode_bidi::{BidiClass, BidiInfo, bidi_class};

/// Marks without a width that count as a letter of one direction.
const LEFT_TO_RIGHT: char = '\u{200E}';
pub(super) const RIGHT_TO_LEFT: char = '\u{200F}';

fn mark_of(rtl: bool) -> char {
    if rtl { RIGHT_TO_LEFT } else { LEFT_TO_RIGHT }
}

/// The direction of a letter, `None` for digits, signs and spaces.
fn direction(letter: char) -> Option<bool> {
    match bidi_class(letter) {
        BidiClass::L => Some(false),
        BidiClass::R | BidiClass::AL => Some(true),
        _ => None,
    }
}

/// Whether the order of a text on the screen can be another one than that of its letters.
pub(super) fn has_right_to_left(text: &str) -> bool {
    !text.is_ascii()
        && text
            .chars()
            .any(|letter| direction(letter) == Some(true) || bidi_class(letter) == BidiClass::AN)
}

/// What the ends of each row lie next to in the paragraph, as directions: digits, signs and spaces take their place from
/// the letters around them, and where a row was cut some of these are in another row.
fn neighbours(text: &str, rtl: bool, rows: &[Range<usize>]) -> Vec<(bool, bool)> {
    let part = |row: &Range<usize>| text.get(row.clone()).unwrap_or_default();
    let mut last = rtl;
    let before: Vec<bool> = rows
        .iter()
        .map(|row| {
            let before = last;
            last = part(row).chars().rev().find_map(direction).unwrap_or(last);
            before
        })
        .collect();
    let mut next = rtl;
    let mut around: Vec<(bool, bool)> = rows
        .iter()
        .zip(before)
        .rev()
        .map(|(row, before)| {
            let after = next;
            let first = part(row)
                .chars()
                .find_map(|letter| match bidi_class(letter) {
                    // A number belongs to English words before it, and else counts as Hebrew.
                    BidiClass::EN => Some(before),
                    BidiClass::AN => Some(true),
                    _ => direction(letter),
                });
            next = first.unwrap_or(next);
            (before, after)
        })
        .collect();
    around.reverse();
    around
}

/// Cuts a line into rows of at most `width`. `reach` says for each byte how much room what is before it takes.
fn rows_of(line: &str, reach: &[Pixels], width: Pixels) -> Vec<Range<usize>> {
    let room = |from: usize, to: usize| reach[to] - reach[from];
    let mut rows = Vec::new();
    // Where the row begins, and the last place found so far where it can end.
    let (mut start, mut fits) = (0, 0);
    let ends = LineSegmenter::new_for_non_complex_scripts(Default::default());
    for end in ends.segment_str(line).filter(|end| *end > 0) {
        loop {
            // Spaces at the end of a row need no room.
            let seen = start + line[start..end].trim_end().len();
            if room(start, seen) <= width {
                fits = end;
                break;
            }
            if fits > start {
                rows.push(start..fits);
                start = fits;
                continue;
            }
            // One word that is wider than a row. At least one letter goes in each.
            let mut cut = None;
            for (at, _) in line[start..end].char_indices().skip(1) {
                if cut.is_some() && room(start, start + at) > width {
                    break;
                }
                cut = Some(start + at);
            }
            let Some(cut) = cut else {
                fits = end;
                break;
            };
            rows.push(start..cut);
            (start, fits) = (cut, cut);
        }
    }
    rows.push(start..line.len());
    rows
}

/// One row of a text.
struct Row {
    /// Its bytes of the text, without the spaces at the end.
    part: Range<usize>,
    /// How many bytes of marks stand before them in what was shaped.
    lead: usize,
    shape: ShapedLine,
}

impl Row {
    fn index_at(&self, x: Pixels, rtl: bool) -> usize {
        self.part.start + index_at(&self.shape, self.lead, self.part.len(), x, rtl)
    }
}

/// The place nearest to `x` in a row of `len` bytes that was shaped behind `lead` bytes of marks. `x` counts from the left
/// end of the row.
pub(super) fn index_at(shape: &ShapedLine, lead: usize, len: usize, x: Pixels, rtl: bool) -> usize {
    let (left, right) = if rtl { (len, 0) } else { (0, len) };
    if x < px(0.) {
        return left;
    }
    let glyphs = shape.runs.iter().flat_map(|run| run.glyphs.iter());
    let mut glyphs = glyphs.peekable();
    while let Some(glyph) = glyphs.next() {
        let next = glyphs.peek().map_or(shape.width(), |next| next.position.x);
        if x >= next {
            continue;
        }
        let shaped = shape.text.as_str();
        let letter = shaped
            .get(glyph.index..)
            .and_then(|text| text.chars().next());
        let after = glyph.index + letter.map_or(0, char::len_utf8);
        // The place before a Hebrew letter is at its right.
        let levels = BidiInfo::new(shaped, None).levels;
        let is_rtl = levels.get(glyph.index).is_some_and(|level| level.is_rtl());
        let in_left_half = x < (glyph.position.x + next) / 2.;
        let index = if in_left_half == is_rtl {
            after
        } else {
            glyph.index
        };
        return index.saturating_sub(lead).min(len);
    }
    right
}

/// The runs of a part of a text.
fn runs_of(all: &[TextRun], part: &Range<usize>) -> Vec<TextRun> {
    let mut start = 0;
    let mut runs = Vec::new();
    for run in all {
        let (from, to) = (start.max(part.start), (start + run.len).min(part.end));
        start += run.len;
        if from < to || (part.is_empty() && start > part.start) {
            let len = to.saturating_sub(from);
            runs.push(TextRun { len, ..run.clone() });
        }
        if start >= part.end && !runs.is_empty() {
            break;
        }
    }
    runs
}

/// A row as it has to be shaped, how many of its bytes are the marks in front, and how many are its text.
pub(super) struct Marked {
    pub text: SharedString,
    pub runs: Vec<TextRun>,
    pub lead: usize,
    pub len: usize,
}

impl Marked {
    /// A row of a paragraph with the direction `rtl`, between letters with the directions `around`.
    fn new(text: &str, runs: &[TextRun], rtl: bool, around: (bool, bool)) -> Self {
        // Spaces at the end of a row are not seen, and would move it.
        let text = text.trim_end();
        let (before, after) = around;
        let mut lead = String::from(mark_of(rtl));
        if before != rtl {
            lead.push(mark_of(before));
        }
        let mut runs = runs_of(runs, &(0..text.len()));
        // The marks are no part of a link or of what is selected.
        let marks = |run: Option<&TextRun>, len| {
            run.map(|run| TextRun {
                len,
                background_color: None,
                underline: None,
                strikethrough: None,
                ..run.clone()
            })
        };
        let first = marks(runs.first(), lead.len());
        let mut last = None;
        let mut shaped = format!("{lead}{text}");
        if after != rtl {
            shaped.push(mark_of(after));
            last = marks(runs.last(), mark_of(after).len_utf8());
        }
        runs.splice(0..0, first);
        runs.extend(last);
        Self {
            text: shaped.into(),
            runs,
            lead: lead.len(),
            len: text.len(),
        }
    }

    /// The row that is the bytes `part` of a line. `runs` are those of the row.
    pub fn cut(line: &str, part: &Range<usize>, runs: &[TextRun], rtl: bool) -> Self {
        let parts = [0..part.start, part.clone(), part.end..line.len()];
        let around = neighbours(line, rtl, &parts)[1];
        let text = line.get(part.clone()).unwrap_or_default();
        Self::new(text, runs, rtl, around)
    }
}

/// A text with its look and its direction.
pub(super) struct Text {
    text: SharedString,
    runs: Vec<TextRun>,
    /// The paragraph runs from right to left.
    rtl: bool,
    size: Pixels,
    row_height: Pixels,
    /// The rows for each width that the layout asked for.
    made: RefCell<Vec<Made>>,
}

/// The rows for a width, or for as much as they need.
struct Made {
    width: Option<Pixels>,
    rows: Rc<[Row]>,
}

impl Text {
    /// Shapes a part of the text that lies between letters of these directions.
    fn row(&self, part: Range<usize>, around: (bool, bool), window: &Window) -> Row {
        let runs = runs_of(&self.runs, &part);
        let Marked {
            text,
            runs,
            lead,
            len,
        } = Marked::new(&self.text[part.clone()], &runs, self.rtl, around);
        let shape = window
            .text_system()
            .shape_line(text, self.size, &runs, None);
        Row {
            part: part.start..part.start + len,
            lead,
            shape,
        }
    }

    fn make(&self, width: Option<Pixels>, window: &Window) -> Rc<[Row]> {
        let mut rows = Vec::new();
        let mut start = 0;
        for line in self.text.split('\n') {
            let whole = self.row(start..start + line.len(), (self.rtl, self.rtl), window);
            match width {
                Some(width) if whole.shape.width() > width => {
                    let parts = rows_of(line, &reach(&whole, line.len()), width);
                    let around = neighbours(line, self.rtl, &parts);
                    let row = |(part, around): (Range<usize>, _)| {
                        self.row(start + part.start..start + part.end, around, window)
                    };
                    rows.extend(parts.into_iter().zip(around).map(row));
                }
                _ => rows.push(whole),
            }
            start += line.len() + 1;
        }
        rows.into()
    }

    /// The rows for a width. The layout asks for several, and draws in one that is rounded to whole pixels of the screen.
    fn rows(&self, width: Option<Pixels>, window: &Window) -> Rc<[Row]> {
        let same = |made: &&Made| match (made.width, width) {
            (Some(made), Some(width)) => (made - width).abs() < px(1.),
            (made, width) => made == width,
        };
        if let Some(made) = self.made.borrow().iter().find(same) {
            return made.rows.clone();
        }
        let rows = self.make(width, window);
        self.made.borrow_mut().push(Made {
            width,
            rows: rows.clone(),
        });
        rows
    }
}

/// How much room the text before each byte of a line takes. The last one is for all of it.
fn reach(line: &Row, len: usize) -> Vec<Pixels> {
    let mut reach = vec![px(0.); len + 1];
    let glyphs = line.shape.runs.iter().flat_map(|run| run.glyphs.iter());
    let mut glyphs = glyphs.peekable();
    while let Some(glyph) = glyphs.next() {
        let next = glyphs
            .peek()
            .map_or(line.shape.width(), |next| next.position.x);
        let after = (glyph.index + 1).checked_sub(line.lead);
        if let Some(reach) = after.and_then(|after| reach.get_mut(after)) {
            *reach += next - glyph.position.x;
        }
    }
    let mut all = px(0.);
    for reach in &mut reach {
        all += *reach;
        *reach = all;
    }
    reach
}

/// Where the rows of the last frame are.
struct Place {
    rows: Rc<[Row]>,
    bounds: Bounds<Pixels>,
    align: TextAlign,
    row_height: Pixels,
    rtl: bool,
}

/// Finds places in a [`BothWays`], once it has been laid out.
#[derive(Clone, Default)]
pub(super) struct BothWaysLayout(Rc<RefCell<Option<Place>>>);

impl BothWaysLayout {
    /// The place in the text nearest to a point.
    pub fn index_for_position(&self, position: Point<Pixels>) -> usize {
        let place = self.0.borrow();
        let Some(place) = place.as_ref() else {
            return 0;
        };
        let down = position.y - place.bounds.top();
        if down < px(0.) {
            return 0;
        }
        let number = (down / place.row_height.max(px(1.))) as usize;
        match (place.rows.get(number), place.rows.last()) {
            (Some(row), _) => row.index_at(position.x - place.left(row), place.rtl),
            (None, Some(last)) => last.part.end,
            (None, None) => 0,
        }
    }
}

impl Place {
    fn left(&self, row: &Row) -> Pixels {
        let free = self.bounds.size.width - row.shape.width();
        let left = match self.align {
            TextAlign::Left => px(0.),
            TextAlign::Center => free / 2.,
            TextAlign::Right => free,
        };
        self.bounds.left() + left
    }
}

/// A text with letters that run from right to left. It takes size and alignment from the element around it.
pub(super) struct BothWays {
    text: SharedString,
    runs: Vec<TextRun>,
    rtl: bool,
    layout: BothWaysLayout,
}

impl BothWays {
    /// `runs` have to fit the text. `rtl`: the paragraph runs from right to left, whatever letter it begins with.
    pub fn new(text: impl Into<SharedString>, runs: Vec<TextRun>, rtl: bool) -> Self {
        Self {
            text: text.into(),
            runs,
            rtl,
            layout: BothWaysLayout::default(),
        }
    }

    pub fn layout(&self) -> &BothWaysLayout {
        &self.layout
    }
}

impl Element for BothWays {
    type RequestLayoutState = Rc<Text>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Rc<Text>) {
        let style = window.text_style();
        let text = Rc::new(Text {
            text: self.text.clone(),
            runs: std::mem::take(&mut self.runs),
            rtl: self.rtl,
            size: style.font_size.to_pixels(window.rem_size()),
            row_height: window.pixel_snap(style.line_height_in_pixels(window.rem_size())),
            made: RefCell::default(),
        });
        let measured = text.clone();
        let measure = move |known: gpui::Size<Option<Pixels>>,
                            room: gpui::Size<AvailableSpace>,
                            window: &mut Window,
                            _: &mut App| {
            let width = known.width.or(match room.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let rows = measured.rows(width, window);
            let widest = rows
                .iter()
                .map(|row| row.shape.width())
                .fold(px(0.), Pixels::max);
            size(widest.ceil(), measured.row_height * rows.len() as f32)
        };
        (
            window.request_measured_layout(Style::default(), measure),
            text,
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        text: &mut Rc<Text>,
        window: &mut Window,
        _: &mut App,
    ) {
        *self.layout.0.borrow_mut() = Some(Place {
            rows: text.rows(Some(bounds.size.width), window),
            bounds,
            align: window.text_style().text_align,
            row_height: text.row_height,
            rtl: text.rtl,
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Rc<Text>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let place = self.layout.0.borrow();
        let Some(place) = place.as_ref() else {
            return;
        };
        let seen = window.content_mask().bounds;
        let (align, width, height) = (place.align, Some(place.bounds.size.width), place.row_height);
        for (number, row) in place.rows.iter().enumerate() {
            let mut origin = place.bounds.origin;
            origin.y += height * number as f32;
            if origin.y + height < seen.top() || origin.y > seen.bottom() {
                continue;
            }
            let shape = &row.shape;
            let drawn = shape
                .paint_background(origin, height, align, width, window, cx)
                .and_then(|()| shape.paint(origin, height, align, width, window, cx));
            if let Err(error) = drawn {
                log::warn!("a row of text could not be drawn: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row as the eye sees it from left to right, without the marks.
    fn seen(text: &str, rtl: bool, row: &Range<usize>, around: (bool, bool)) -> String {
        let marks = |rtl, other| [mark_of(rtl), mark_of(other)].iter().collect::<String>();
        let text = text[row.clone()].trim_end();
        let row = marks(rtl, around.0) + text + &marks(around.1, rtl);
        let info = BidiInfo::new(&row, None);
        let paragraph = info.paragraphs.first().expect("a paragraph");
        assert_eq!(paragraph.level.is_rtl(), rtl);
        let line = info.reorder_line(paragraph, paragraph.range.clone());
        let marks = [LEFT_TO_RIGHT, RIGHT_TO_LEFT];
        line.chars().filter(|c| !marks.contains(c)).collect()
    }

    /// The rows of a line in which each letter is ten pixels wide.
    fn rows(line: &str, rtl: bool, width: f32) -> Vec<String> {
        let mut reach = Vec::new();
        for (number, letter) in line.chars().enumerate() {
            reach.push(px(number as f32 * 10.));
            let after = px((number + 1) as f32 * 10.);
            reach.extend(vec![after; letter.len_utf8() - 1]);
        }
        reach.push(px(line.chars().count() as f32 * 10.));
        let rows = rows_of(line, &reach, px(width));
        assert_eq!(rows.first().map(|row| row.start), Some(0));
        assert_eq!(rows.last().map(|row| row.end), Some(line.len()));
        assert!(rows.windows(2).all(|two| two[0].end == two[1].start));
        let around = neighbours(line, rtl, &rows);
        let row = rows.iter().zip(around);
        row.map(|(row, around)| seen(line, rtl, row, around))
            .collect()
    }

    #[test]
    fn a_hebrew_paragraph_begins_in_the_first_row() {
        let text = "אחת שתיים שלוש ארבע חמש";
        assert_eq!(rows(text, true, 100.), ["םייתש תחא", "עברא שולש", "שמח"]);
        // The space after a word does not need to fit.
        assert_eq!(rows(text, true, 90.), ["םייתש תחא", "עברא שולש", "שמח"]);
        assert_eq!(rows(text, true, 80.), ["תחא", "םייתש", "שולש", "שמח עברא"]);
        assert_eq!(rows(text, true, 1000.), ["שמח עברא שולש םייתש תחא"]);
        assert_eq!(rows("", true, 10.), [""]);
    }

    #[test]
    fn a_word_that_is_wider_than_a_row_is_cut() {
        assert_eq!(rows("אבגדהוז", true, 30.), ["גבא", "והד", "ז"]);
        assert_eq!(rows("אב גדהוז", true, 30.), ["בא", "הדג", "זו"]);
        // A row has a letter, also where not even that fits.
        assert_eq!(rows("אבג", true, 1.), ["א", "ב", "ג"]);
    }

    #[test]
    fn what_stands_at_the_end_of_a_row_keeps_its_side() {
        // The comma belongs to the English words, and they are cut after it.
        assert_eq!(rows("אבג abc, def גדה", true, 90.), ["abc, גבא", "הדג def"]);
        // After a Hebrew word it is at the left of that.
        assert_eq!(
            rows("abc אבג, דהו xyz", false, 90.),
            ["abc ,גבא", "והד xyz"]
        );
        // A number that goes on after English words is at the right of them, and after Hebrew ones at the left.
        assert_eq!(rows("אב abc 12 def", true, 60.), ["abc בא", "12 def"]);
        assert_eq!(rows("אב גדה 12 def", true, 60.), ["הדג בא", "def 12"]);
        // What an English paragraph has of Hebrew.
        assert_eq!(rows("abc אבג דהו def", false, 80.), ["abc גבא", "והד def"]);
    }

    #[test]
    fn dates_paths_and_brackets_stay_whole() {
        let text = "אבג 24/12/2026 (דהו) C:\\Users\\dana https://a.b/c?d=1 זחט";
        assert_eq!(
            rows(text, true, 200.),
            [
                ")והד( 24/12/2026 גבא",
                "C:\\Users\\dana",
                "https://a.b/c?d=1",
                "טחז"
            ]
        );
    }

    #[test]
    fn only_right_to_left_letters_need_it() {
        for (text, needs) in [
            ("report 12.5", false),
            ("Größe – “x” 日本語", false),
            ("דוח 12.5", true),
            ("report דוח", true),
            ("تقرير", true),
        ] {
            assert_eq!(has_right_to_left(text), needs, "{text}");
        }
    }
}
