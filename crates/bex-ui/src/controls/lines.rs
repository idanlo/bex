//! Text of several rows with file names in it: the titles and messages of dialogs, tooltips, info bars.

use std::{borrow::Cow, cell::Cell, ops::Range, rc::Rc};

use gpui::{
    App, AvailableSpace, Bounds, Element, ElementId, Font, FontWeight, GlobalElementId,
    HighlightStyle, IndentAdjustment, InspectorElementId, IntoElement, LayoutId, LineFragment,
    Pixels, RenderOnce, ShapedLine, SharedString, Style, StyledText, TextStyle, WhiteSpace, Window,
    px, size,
};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

use super::label::LEFT_TO_RIGHT;
use crate::typography::{Fonts, LIST, text_width};

/// The mark that counts as a Hebrew letter. It has no width.
const RIGHT_TO_LEFT: char = '\u{200F}';

/// A text that goes on in the next row where its room ends, and that can have file names in it.
///
/// The sentence runs from left to right, also when it begins with a Hebrew name, and a Hebrew name that takes two rows
/// begins in the upper one. GPUI by itself gets both wrong: it lets the first letter decide the direction, and it cuts
/// rows in the order of the picture, in which the end of a Hebrew name comes first.
///
/// It takes size, colour, alignment and `line_clamp` from the element around it, and does not shorten the last row. For
/// one line that is shortened use [`crate::Label`].
#[derive(IntoElement)]
pub struct Sentence {
    text: SharedString,
    strong: Range<usize>,
    has_paths: bool,
}

impl Sentence {
    /// The text, with a `\n` where a row has to end.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            strong: 0..0,
            has_paths: false,
        }
    }

    /// Makes a part of the text bold: these bytes.
    pub fn strong(mut self, part: Range<usize>) -> Self {
        self.strong = part;
        self
    }

    /// For a text that can have a path in it. The names in a path follow each other from left to right, also when they
    /// are Hebrew, and its backslashes stay where they are. Without this two Hebrew names side by side are one piece that
    /// is read from the right.
    pub fn paths(mut self) -> Self {
        self.has_paths = true;
        self
    }
}

impl RenderOnce for Sentence {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        if has_right_to_left(&self.text) {
            return Rows { text: self.into() }.into_any_element();
        }
        if self.strong.is_empty() {
            return self.text.into_any_element();
        }
        let strong = HighlightStyle {
            font_weight: Some(STRONG),
            ..HighlightStyle::default()
        };
        StyledText::new(self.text)
            .with_highlights([(self.strong, strong)])
            .into_any_element()
    }
}

const STRONG: FontWeight = FontWeight::SEMIBOLD;

fn has_right_to_left(text: &str) -> bool {
    let right_to_left = |letter| {
        matches!(
            bidi_class(letter),
            BidiClass::R | BidiClass::AL | BidiClass::AN
        )
    };
    !text.is_ascii() && text.chars().any(right_to_left)
}

/// The text with a mark behind the backslashes and slashes in it, so that the names around them are pieces of their own.
fn mark_paths(text: &str) -> String {
    let separates = |letter: &char| matches!(letter, '\\' | '/');
    let mut marked = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        marked.push(letter);
        if separates(&letter) && !letters.peek().is_some_and(separates) {
            marked.push(LEFT_TO_RIGHT);
        }
    }
    marked
}

/// A row as it is drawn.
struct Row {
    text: SharedString,
    /// How many bytes of it are marks in front of the letters.
    in_front: usize,
    /// The letters in the paragraph.
    letters: Range<usize>,
}

impl Row {
    /// Where a part of the paragraph is in this row. The marks go with the letters they stand at.
    fn part(&self, part: &Range<usize>) -> Range<usize> {
        let letters = &self.letters;
        let (start, end) = (part.start.max(letters.start), part.end.min(letters.end));
        if start >= end {
            return 0..0;
        }
        let at = |place: usize| place - letters.start + self.in_front;
        let start = if start == letters.start { 0 } else { at(start) };
        let end = if end == letters.end {
            self.text.len()
        } else {
            at(end)
        };
        start..end
    }
}

/// Cuts a paragraph into the rows that begin at `cuts`, each as a text that is drawn correctly on its own.
fn cut(paragraph: &str, cuts: impl IntoIterator<Item = usize>) -> Vec<Row> {
    let levels = BidiInfo::new(paragraph, Some(Level::ltr())).levels;
    // Digits and punctuation look at the letters around them. Where a Hebrew name is cut, these are in the other row, and
    // the mark takes their place.
    let within_name = |at: usize| {
        let is_in = |at: usize| levels.get(at).is_some_and(|level| level.number() > 0);
        at > 0 && is_in(at - 1) && is_in(at)
    };
    let mut start = 0;
    let row = |end: usize| {
        let mut row = String::from(LEFT_TO_RIGHT);
        if within_name(start) {
            row.push(RIGHT_TO_LEFT);
        }
        let in_front = row.len();
        let letters = paragraph[start..end].trim_end();
        row.push_str(letters);
        if within_name(end) {
            row.push(RIGHT_TO_LEFT);
        }
        let letters = start..start + letters.len();
        start = end;
        Row {
            text: row.into(),
            in_front,
            letters,
        }
    };
    cuts.into_iter().chain([paragraph.len()]).map(row).collect()
}

/// A row of a file name in [`name_lines`], as it is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameLine {
    /// Only for drawing: it has marks in it that are not in the name.
    pub text: SharedString,
    in_front: usize,
    letters: Range<usize>,
}

impl NameLine {
    /// Where the first letters of the name are in this line, up to this byte of the name.
    pub fn start_of_name(&self, end: usize) -> Range<usize> {
        let end = end.min(self.letters.end).saturating_sub(self.letters.start);
        self.in_front..self.in_front + end
    }
}

/// A file name in as many lines as it needs, `most` at the most, and whether it had to be shortened for that. The last
/// line then gives up letters in its middle, so that the extension survives.
///
/// It is in the [`LIST`] style. Draw each line by itself, without wrapping. The name runs from left to right as a whole,
/// also when it is Hebrew, as in [`Label`](crate::Label).
///
/// GPUI wraps text by itself too, but shortens only one line in the middle, and puts the end of a Hebrew name first.
pub fn name_lines(
    name: &str,
    most: usize,
    width: Pixels,
    fonts: &Fonts,
    window: &Window,
) -> (Vec<NameLine>, bool) {
    // A name on another system can have a line break in it.
    let name = name.replace(['\n', '\r'], " ");
    let style = LIST.scaled(fonts.scale);
    let measure = |text: SharedString| text_width(&text, &fonts.small, style, window);
    let is_plain = name.is_ascii();
    let drawn = |row: Row| match is_plain {
        true => NameLine {
            text: row.text[row.in_front..].to_owned().into(),
            in_front: 0,
            letters: row.letters,
        },
        false => NameLine {
            text: row.text,
            in_front: row.in_front,
            letters: row.letters,
        },
    };
    let whole = drawn(cut(&name, []).remove(0));
    if measure(whole.text.clone()) <= width {
        return (vec![whole], false);
    }
    let font = Font {
        weight: style.weight,
        ..fonts.small.clone()
    };
    let mut wrapper = window.text_system().line_wrapper(font, style.size);
    let words = [LineFragment::text(&name)];
    let cuts = wrapper.wrap_line(&words, width, IndentAdjustment::NoIndent);
    let cuts: Vec<_> = cuts.map(|cut| cut.ix).collect();
    let mut lines: Vec<_> = cut(&name, cuts.iter().copied())
        .into_iter()
        .map(drawn)
        .collect();
    if lines.len() <= most {
        return (lines, false);
    }
    let start = most.checked_sub(2).map_or(0, |last| cuts[last]);
    lines.truncate(most.saturating_sub(1));
    // Where letters begin in what is left of the name.
    let rest = &name[start..];
    let places: Vec<_> = rest.char_indices().map(|(at, _)| at).collect();
    // The extension, with its dot, stays whole where there is room for a bit of the name as well.
    let extension = rest.rfind('.').map_or(0, |dot| rest[dot..].chars().count());
    let extension = if extension <= LONGEST_EXTENSION {
        extension
    } else {
        0
    };
    let shortened = |kept: usize| {
        let tail = match kept > extension {
            true => extension.max(kept / 3),
            false => kept / 3,
        };
        let (head, tail) = (places[kept - tail], places.len() - tail);
        let tail = places.get(tail).copied().unwrap_or(rest.len());
        let letters = format!(
            "{}\u{2026}{}",
            rest[..head].trim_end(),
            rest[tail..].trim_start()
        );
        // The direction of what stands in front decides where digits at the start of this line go.
        let text = format!("{}{letters}", &name[..start]);
        let row = cut(&text, (start > 0).then_some(start)).pop()?;
        let line = drawn(row);
        let head = start..start + rest[..head].trim_end().len();
        Some(NameLine {
            letters: head,
            ..line
        })
    };
    // Every letter more makes it wider, near enough: the widest that has room is found by halving.
    let (mut fits, mut too_many) = (1, places.len().min(MOST_LETTERS));
    while fits + 1 < too_many {
        let half = (fits + too_many) / 2;
        let has_room = shortened(half).is_some_and(|line| measure(line.text) <= width);
        match has_room {
            true => fits = half,
            false => too_many = half,
        }
    }
    lines.extend(shortened(fits.min(places.len() - 1)));
    (lines, true)
}

/// What follows a dot after more letters than this, the dot included, is hardly an extension.
const LONGEST_EXTENSION: usize = 6;

/// More letters than any line of a name has room for.
const MOST_LETTERS: usize = 400;

/// The look of the text around an element. Measuring happens after the elements around it have been left, so it is kept.
struct Look {
    style: TextStyle,
    /// The same for the bold part.
    strong: TextStyle,
    font_size: Pixels,
    row_height: Pixels,
}

impl Look {
    fn now(window: &Window) -> Self {
        let style = window.text_style();
        Self {
            font_size: style.font_size.to_pixels(window.rem_size()),
            row_height: window.pixel_snap(style.line_height_in_pixels(window.rem_size())),
            strong: TextStyle {
                font_weight: STRONG,
                ..style.clone()
            },
            style,
        }
    }

    /// The row with its bold part. `strong` is a part of the paragraph.
    fn shape(&self, row: Row, strong: &Range<usize>, window: &Window) -> ShapedLine {
        let strong = row.part(strong);
        let text = row.text;
        let runs: Vec<_> = [
            (strong.start, &self.style),
            (strong.len(), &self.strong),
            (text.len() - strong.end, &self.style),
        ]
        .into_iter()
        .filter(|(len, _)| *len > 0)
        .map(|(len, style)| style.to_run(len))
        .collect();
        window
            .text_system()
            .shape_line(text, self.font_size, &runs, None)
    }

    /// The rows, and whether there are more of them than the text has by itself.
    fn rows(
        &self,
        text: &Marked,
        width: Option<Pixels>,
        window: &Window,
        cx: &App,
    ) -> (Vec<ShapedLine>, bool) {
        let width = width.filter(|_| self.style.white_space == WhiteSpace::Normal);
        let mut rows = Vec::new();
        let mut wraps = false;
        let mut start = 0;
        for paragraph in text.text.split('\n') {
            let strong = text.strong.start.saturating_sub(start)
                ..text.strong.end.saturating_sub(start).min(paragraph.len());
            start += paragraph.len() + 1;
            let shape = |row| self.shape(row, &strong, window);
            let whole: Vec<_> = cut(paragraph, []).into_iter().map(shape).collect();
            match width {
                Some(width) if whole.iter().any(|row| row.width() > width) => {
                    wraps = true;
                    // Bold letters are the wider ones: what has room in bold has room.
                    let style = if strong.is_empty() {
                        &self.style
                    } else {
                        &self.strong
                    };
                    let mut wrapper = cx.text_system().line_wrapper(style.font(), self.font_size);
                    let words = text.words(paragraph);
                    let words = [LineFragment::text(&words)];
                    let cuts = wrapper.wrap_line(&words, width, IndentAdjustment::NoIndent);
                    rows.extend(
                        cut(paragraph, cuts.map(|cut| cut.ix))
                            .into_iter()
                            .map(shape),
                    );
                }
                _ => rows.extend(whole),
            }
        }
        rows.truncate(self.style.line_clamp.unwrap_or(usize::MAX));
        (rows, wraps)
    }
}

/// The text of a [`Sentence`] with what its paths need.
#[derive(Clone)]
struct Marked {
    text: SharedString,
    strong: Range<usize>,
    has_paths: bool,
}

impl From<Sentence> for Marked {
    fn from(sentence: Sentence) -> Self {
        let Sentence {
            text,
            strong,
            has_paths,
        } = sentence;
        if !has_paths {
            return Self {
                text,
                strong,
                has_paths,
            };
        }
        let before = mark_paths(&text[..strong.start]);
        let bold = mark_paths(&text[strong.clone()]);
        let after = mark_paths(&text[strong.end..]);
        Self {
            strong: before.len()..before.len() + bold.len(),
            text: format!("{before}{bold}{after}").into(),
            has_paths,
        }
    }
}

impl Marked {
    /// The paragraph as it is asked for places where a row can end. The rules for text allow one between the two backslashes
    /// of a server, and one between `C:` and the backslash behind it. So a letter stands for them there, one that is not
    /// narrower.
    fn words<'a>(&self, paragraph: &'a str) -> Cow<'a, str> {
        if self.has_paths {
            paragraph.replace('\\', "z").into()
        } else {
            paragraph.into()
        }
    }

    /// Whether the places where rows end are worked out with letters that are wider than those that are drawn.
    fn is_measured_wide(&self) -> bool {
        self.has_paths || !self.strong.is_empty()
    }
}

/// A [`Sentence`] with Hebrew or Arabic in it.
struct Rows {
    text: Marked,
}

impl Element for Rows {
    /// The room that a bold text, or one with paths, was cut into rows for.
    type RequestLayoutState = Rc<Cell<Option<Pixels>>>;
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (text, look) = (self.text.clone(), Look::now(window));
        let cut_for = Self::RequestLayoutState::default();
        let measured = cut_for.clone();
        let measure = move |known: gpui::Size<Option<Pixels>>,
                            room: gpui::Size<AvailableSpace>,
                            window: &mut Window,
                            cx: &mut App| {
            let width = known.width.or(match room.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let (rows, wraps) = look.rows(&text, width, window, cx);
            let widest = rows.iter().map(ShapedLine::width).fold(px(0.), Pixels::max);
            let widest = match width {
                // Painting works the rows out again. In less room than there was here, some would end sooner.
                Some(width) if wraps && text.is_measured_wide() => {
                    measured.set(Some(width));
                    width.max(widest)
                }
                _ => widest,
            };
            size(widest.ceil(), look.row_height * rows.len() as f32)
        };
        (
            window.request_measured_layout(Style::default(), measure),
            cut_for,
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        cut_for: &mut Self::RequestLayoutState,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let look = Look::now(window);
        // The layout rounds to whole pixels of the screen. Half a pixel less must not take a word to another row.
        let width = bounds.size.width + px(1.);
        // Where a row ends is not where its letters end in these texts, so a pixel more can be room for another word.
        let width = cut_for
            .get()
            .filter(|cut_for| (width - *cut_for).abs() <= px(2.))
            .unwrap_or(width);
        let mut origin = bounds.origin;
        for row in look.rows(&self.text, Some(width), window, cx).0 {
            let (align, width) = (look.style.text_align, Some(bounds.size.width));
            if let Err(error) = row.paint(origin, look.row_height, align, width, window, cx) {
                log::warn!("a row of text could not be drawn: {error}");
            }
            origin.y += look.row_height;
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, InteractiveElement as _, ParentElement as _, Render, Styled as _, TestAppContext,
        VisualTestContext, div,
    };
    use unicode_bidi::{Direction, get_base_direction};

    use super::*;
    use crate::name_from_left;

    /// The row as the eye sees it from left to right.
    fn seen(row: &str) -> String {
        let info = BidiInfo::new(row, None);
        let paragraph = info.paragraphs.first().expect("a paragraph");
        let line = info.reorder_line(paragraph, paragraph.range.clone());
        let marks = [LEFT_TO_RIGHT, RIGHT_TO_LEFT];
        line.chars().filter(|c| !marks.contains(c)).collect()
    }

    #[test]
    fn names_run_from_left_to_right() {
        for name in [
            "חוזה שכירות (סופי) v2",
            "דוח 2026.pdf",
            "תقرير.txt",
            "(סופי) דוח.docx",
            "Report 2026 דוח v2.txt",
            "2024",
            "",
        ] {
            let drawn = name_from_left(name.into());
            assert_ne!(get_base_direction(drawn.as_ref()), Direction::Rtl, "{name}");
            // What stands in front is all there is besides the name, so that a mark on some of its letters can move by it.
            assert!(drawn.ends_with(name), "{name}");
        }
        assert_eq!(name_from_left("report.pdf".into()), "report.pdf");
    }

    #[test]
    fn a_sentence_that_begins_with_a_hebrew_name_runs_from_left_to_right() {
        let rows = cut("“דוח.zip” is protected.", []);
        assert_eq!(rows.len(), 1);
        assert_eq!(seen(&rows[0].text), "“חוד.zip” is protected.");
    }

    #[test]
    fn a_name_in_two_rows_begins_in_the_upper_one() {
        let text = "Delete “חוזה הרצל 12 תל, אביב.docx” permanently?";
        let at = |word: &str| text.find(word).expect("a word");
        for (cut_at, expected) in [
            // Read from the right: the name goes on where it stopped.
            (
                "הרצל",
                ["Delete “הזוח", "ביבא ,לת 12 לצרה.docx” permanently?"],
            ),
            // A number at the start or the end of a row stays on its side of the name.
            (
                "12",
                ["Delete “לצרה הזוח", "ביבא ,לת 12.docx” permanently?"],
            ),
            (
                "תל",
                ["Delete “12 לצרה הזוח", "ביבא ,לת.docx” permanently?"],
            ),
            // So does a comma.
            (
                "אביב",
                ["Delete “,לת 12 לצרה הזוח", "ביבא.docx” permanently?"],
            ),
            (
                "permanently",
                ["Delete “ביבא ,לת 12 לצרה הזוח.docx”", "permanently?"],
            ),
        ] {
            let rows = cut(text, [at(cut_at)]);
            let rows: Vec<_> = rows.iter().map(|row| seen(&row.text)).collect();
            assert_eq!(rows, expected, "cut before {cut_at}");
        }
    }

    #[test]
    fn a_path_is_one_piece_from_left_to_right() {
        for (path, expected) in [
            (r"C:\חוזה\דירה\הרצל.docx", r"C:\הזוח\הריד\לצרה.docx"),
            (r"C:\חוזה 12\34 דירה", r"C:\12 הזוח\34 הריד"),
            (r"\\שרת\מכירות\", r"\\תרש\תוריכמ\"),
            // A drive on a share.
            (
                r"מכירות הצפון 2026 (\\10.77.0.1) (V:)",
                r"2026 ןופצה תוריכמ (\\10.77.0.1) (V:)",
            ),
            (r"מכירות (\\שרת\צפון) (V:)", r"תוריכמ (\\תרש\ןופצ) (V:)"),
            ("s3://bucket/חוזה/דירה/", "s3://bucket/הזוח/הריד/"),
        ] {
            let rows = cut(&mark_paths(path), []);
            assert_eq!(seen(&rows[0].text), expected, "{path}");
        }
        assert_eq!(mark_paths(r"\\server"), "\\\\\u{200E}server");
    }

    #[test]
    fn the_bold_part_goes_through_the_rows() {
        let text = "1 file in חוזה הרצל תל אביב has the same name";
        let at = |word: &str| text.find(word).expect("a word");
        let strong = at("חוזה")..at(" has");
        let bold = |cuts: &[usize]| -> Vec<String> {
            let rows = cut(text, cuts.iter().copied());
            let marks = [LEFT_TO_RIGHT, RIGHT_TO_LEFT];
            rows.iter()
                .map(|row| row.text[row.part(&strong)].replace(marks, ""))
                .collect()
        };
        assert_eq!(bold(&[]), ["חוזה הרצל תל אביב"]);
        assert_eq!(bold(&[at("תל"), at("has")]), ["חוזה הרצל", "תל אביב", ""]);
        assert_eq!(
            bold(&[at("חוזה"), at("same")]),
            ["", "חוזה הרצל תל אביב", ""]
        );
    }

    #[gpui::test]
    fn the_rows_of_a_path_follow_its_words(cx: &mut TestAppContext) {
        struct Empty;
        impl Render for Empty {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let (before, path, after) = (
            "1 file in ",
            r"\\server\ops\דוח סיכום שנתי לקוחות\חשבוניות 2026 סיכום 1 סיכום 2",
            " has the same name as a file you're copying.",
        );
        let text = format!("{before}{path}{after}");
        let sentence = Sentence::new(text.clone())
            .strong(before.len()..before.len() + path.len())
            .paths();
        let marked = Marked::from(sentence);
        let marks = [LEFT_TO_RIGHT, RIGHT_TO_LEFT];
        assert_eq!(
            marked.text[marked.strong.clone()].replace(marks, ""),
            path,
            "the bold part"
        );
        let window = cx.add_window(|_, _| Empty);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for width in [90., 140., 200., 300., 420.] {
            let width = px(width);
            let (rows, wraps) =
                cx.update(|window, cx| Look::now(window).rows(&marked, Some(width), window, cx));
            assert!(wraps);
            for row in &rows {
                // In tests a mark is as wide as a letter, and a row has up to three of its own.
                let marks = row.width() / row.text.chars().count() as f32 * 3.;
                assert!(row.width() - marks <= width, "{:?} in {width}", row.text);
            }
            let rows: Vec<_> = rows.iter().map(|row| row.text.replace(marks, "")).collect();
            // All of it is there and nothing changed places.
            assert_eq!(rows.concat().replace(' ', ""), text.replace(' ', ""));
            if width >= px(200.) {
                assert_eq!(rows.join(" "), text, "only cut where a word ends");
            }
        }
        let (rows, wraps) =
            cx.update(|window, cx| Look::now(window).rows(&marked, None, window, cx));
        assert!(!wraps);
        assert_eq!(rows.len(), 1);
    }

    #[gpui::test]
    fn a_name_below_a_picture_takes_two_lines_and_keeps_its_extension(cx: &mut TestAppContext) {
        struct Empty;
        impl Render for Empty {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        cx.update(|cx| crate::Theme::init(crate::ThemeChoice::Dark, cx));
        let window = cx.add_window(|_, _| Empty);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let marks = [LEFT_TO_RIGHT, RIGHT_TO_LEFT];
        for name in [
            "a.txt",
            "Quarterly report for the northern region final version 12.xlsx",
            "IMG_20261230_112233_a_long_name_without_any_space_in_it_at_all.jpeg",
            "חוזה שכירות דירה ברחוב הרצל תל אביב קומה שלישית סופי.docx",
            "a\nb.txt",
            "日本語日本語日本語日本語日本語日本語日本語日本語日本語日本語日本語.txt",
            "",
        ] {
            for width in [px(60.), px(96.), px(250.)] {
                let (lines, shortened) = cx.update(|window, cx| {
                    let fonts = crate::ActiveTheme::theme(cx).fonts.clone();
                    let (lines, shortened) = name_lines(name, 2, width, &fonts, window);
                    for line in &lines {
                        let wide = text_width(&line.text, &fonts.small, LIST, window);
                        // In tests a mark is as wide as a letter. It has no width on Windows.
                        let marks = line.text.matches(marks).count() as f32 * px(12.);
                        assert!(wide - marks <= width, "{line:?} is {wide:?} in {width:?}");
                    }
                    (lines, shortened)
                });
                assert!((1..=2).contains(&lines.len()), "{lines:?}");
                let text = |line: &NameLine| line.text.replace(marks, "");
                let all: Vec<_> = lines.iter().map(text).collect();
                if shortened {
                    let last = all.last().expect("a line");
                    assert!(last.contains('\u{2026}'), "{all:?}");
                    let (_, end) = last.rsplit_once('\u{2026}').expect("its end");
                    assert!(name.ends_with(end), "{all:?}");
                    if width > px(60.) {
                        let extension = name.rsplit('.').next().unwrap_or_default();
                        assert!(end.ends_with(&format!(".{extension}")), "{all:?}");
                    }
                } else {
                    let squeezed = |text: &str| text.replace([' ', '\n'], "");
                    assert_eq!(squeezed(&all.concat()), squeezed(name));
                }
                let first = name.chars().next().map_or(0, char::len_utf8);
                let marked = &lines[0].text[lines[0].start_of_name(first)];
                assert!(
                    name.starts_with(marked) && marked.len() == first,
                    "{marked}"
                );
            }
        }
    }

    #[test]
    fn only_right_to_left_letters_need_it() {
        for (text, needs) in [
            ("report.pdf", false),
            ("“report.pdf” is protected…", false),
            ("日本語.txt", false),
            ("“דוח.pdf” is protected.", true),
            ("تقرير", true),
        ] {
            assert_eq!(has_right_to_left(text), needs, "{text}");
        }
    }

    #[gpui::test]
    fn it_takes_the_rows_it_needs(cx: &mut TestAppContext) {
        struct Page(&'static str, Option<usize>);
        impl Render for Page {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let text = div()
                    .debug_selector(|| "text".into())
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .child(Sentence::new(self.0));
                let text = match self.1 {
                    Some(rows) => text.line_clamp(rows),
                    None => text,
                };
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .w(px(200.))
                    .child(text)
            }
        }
        let long = "“חוזה שכירות דירה ברחוב הרצל תל אביב.docx” is protected.";
        for (text, clamp, rows) in [
            ("דוח", None, 1),
            ("דוח\nabc\nחוזה", None, 3),
            (long, Some(2), 2),
        ] {
            let window = cx.add_window(|_, _| Page(text, clamp));
            let mut cx = VisualTestContext::from_window(window.into(), cx);
            cx.run_until_parked();
            let bounds = cx.debug_bounds("text").expect("the text");
            assert_eq!(bounds.size.height, px(20.) * rows as f32, "{text}");
            assert!(bounds.size.width <= px(200.), "{text}");
        }
        let window = cx.add_window(|_, _| Page(long, None));
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let bounds = cx.debug_bounds("text").expect("the text");
        assert!(bounds.size.height > px(40.), "{bounds:?}");
    }
}
