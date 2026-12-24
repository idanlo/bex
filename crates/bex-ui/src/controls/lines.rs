//! Text of several rows with file names in it: the titles and messages of dialogs, tooltips, info bars.

use gpui::{
    App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, IndentAdjustment,
    InspectorElementId, IntoElement, LayoutId, LineFragment, Pixels, RenderOnce, ShapedLine,
    SharedString, Style, TextStyle, WhiteSpace, Window, px, size,
};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

use super::label::LEFT_TO_RIGHT;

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
}

impl Sentence {
    /// The text, with a `\n` where a row has to end.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into() }
    }
}

impl RenderOnce for Sentence {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        if has_right_to_left(&self.text) {
            Rows { text: self.text }.into_any_element()
        } else {
            self.text.into_any_element()
        }
    }
}

fn has_right_to_left(text: &str) -> bool {
    let right_to_left = |letter| {
        matches!(
            bidi_class(letter),
            BidiClass::R | BidiClass::AL | BidiClass::AN
        )
    };
    !text.is_ascii() && text.chars().any(right_to_left)
}

/// Cuts a paragraph into the rows that begin at `cuts`, each as a text that is drawn correctly on its own.
fn cut(paragraph: &str, cuts: impl IntoIterator<Item = usize>) -> Vec<SharedString> {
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
        row.push_str(paragraph[start..end].trim_end());
        if within_name(end) {
            row.push(RIGHT_TO_LEFT);
        }
        start = end;
        row.into()
    };
    cuts.into_iter().chain([paragraph.len()]).map(row).collect()
}

/// The look of the text around an element. Measuring happens after the elements around it have been left, so it is kept.
struct Look {
    style: TextStyle,
    font_size: Pixels,
    row_height: Pixels,
}

impl Look {
    fn now(window: &Window) -> Self {
        let style = window.text_style();
        Self {
            font_size: style.font_size.to_pixels(window.rem_size()),
            row_height: window.pixel_snap(style.line_height_in_pixels(window.rem_size())),
            style,
        }
    }

    fn rows(
        &self,
        text: &str,
        width: Option<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Vec<ShapedLine> {
        let width = width.filter(|_| self.style.white_space == WhiteSpace::Normal);
        let shape = |row: SharedString| {
            let run = self.style.to_run(row.len());
            window
                .text_system()
                .shape_line(row, self.font_size, &[run], None)
        };
        let mut rows = Vec::new();
        for paragraph in text.split('\n') {
            let whole = cut(paragraph, []).into_iter().map(shape);
            let whole: Vec<_> = whole.collect();
            match width {
                Some(width) if whole.iter().any(|row| row.width() > width) => {
                    let mut wrapper = cx
                        .text_system()
                        .line_wrapper(self.style.font(), self.font_size);
                    let text = [LineFragment::text(paragraph)];
                    let cuts = wrapper.wrap_line(&text, width, IndentAdjustment::NoIndent);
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
        rows
    }
}

/// A [`Sentence`] with Hebrew or Arabic in it.
struct Rows {
    text: SharedString,
}

impl Element for Rows {
    type RequestLayoutState = ();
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
    ) -> (LayoutId, ()) {
        let (text, look) = (self.text.clone(), Look::now(window));
        let measure = move |known: gpui::Size<Option<Pixels>>,
                            room: gpui::Size<AvailableSpace>,
                            window: &mut Window,
                            cx: &mut App| {
            let width = known.width.or(match room.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
            let rows = look.rows(&text, width, window, cx);
            let widest = rows.iter().map(ShapedLine::width).fold(px(0.), Pixels::max);
            size(widest.ceil(), look.row_height * rows.len() as f32)
        };
        (
            window.request_measured_layout(Style::default(), measure),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let look = Look::now(window);
        // The layout rounds to whole pixels of the screen. Half a pixel less must not take a word to another row.
        let width = bounds.size.width + px(1.);
        let mut origin = bounds.origin;
        for row in look.rows(&self.text, Some(width), window, cx) {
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
        assert_eq!(seen(&rows[0]), "“חוד.zip” is protected.");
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
            let rows: Vec<_> = rows.iter().map(|row| seen(row)).collect();
            assert_eq!(rows, expected, "cut before {cut_at}");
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
