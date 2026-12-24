//! A page's text in reading order.
//!
//! A PDF says where each glyph goes and nothing about words or lines. Glyphs come in the order they were drawn, which
//! is nearly always the reading order of lines; within a line their position decides, because Hebrew and Arabic are
//! drawn from either end.

use std::collections::HashSet;

use hayro::{
    WatchFn,
    hayro_interpret::{
        BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
        InterpreterCache, InterpreterSettings, SoftMask, TransformExt,
        font::{Glyph, GlyphRun},
        hayro_cmap::BfString,
        interpret_page,
    },
    hayro_syntax::page::Page,
    kurbo::{BezPath, Point, Rect, Vec2},
};
use icu_normalizer::ComposingNormalizerBorrowed;

/// Enough for any page somebody reads. A drawing made of letters stops here.
const MOST: usize = 200_000;

pub fn extract<'a>(
    page: &'a Page<'a>,
    cache: &InterpreterCache<'a>,
    settings: &InterpreterSettings,
    watch: WatchFn,
) -> String {
    let (width, height) = page.render_dimensions();
    let mut context = Context::new(
        page.initial_transform(true).to_kurbo(),
        Rect::new(0.0, 0.0, width.into(), height.into()),
        cache,
        page.xref(),
        settings.clone(),
    );
    let mut glyphs = Collector {
        glyphs: Vec::new(),
        seen: HashSet::new(),
        watch,
    };
    interpret_page(page, &mut context, &mut glyphs);
    lines(glyphs.glyphs)
}

/// A glyph on the upright page, in points from its top left corner.
#[derive(Clone, Debug)]
struct Placed {
    text: String,
    /// Where it starts and ends along the line, and where the line is across that direction.
    start: f64,
    end: f64,
    across: f64,
    size: f64,
    /// Which way the line runs, of length 1.
    along: Vec2,
}

struct Collector {
    glyphs: Vec<Placed>,
    /// Bold is often made by drawing the same text twice.
    seen: HashSet<(u32, i32, i32)>,
    /// Told before everything the page draws. Unwinds when it is time to stop.
    watch: WatchFn,
}

impl Collector {
    /// Whether this character was already drawn right here. `at` counts in sizes of the font.
    fn is_repeat(&mut self, c: char, at: Vec2) -> bool {
        // The narrowest letters are 0.2 wide, and copies are moved by much less.
        let (x, y) = ((at.x * 12.0).round() as i32, (at.y * 12.0).round() as i32);
        let near = |i: i32| {
            (
                c.into(),
                x.saturating_add(i % 3 - 1),
                y.saturating_add(i / 3 - 1),
            )
        };
        let repeat = (0..9).any(|i| self.seen.contains(&near(i)));
        self.seen.insert((c.into(), x, y));
        repeat
    }
}

impl Device<'_> for Collector {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, _: &DrawMode) {
        (self.watch)(0);
        for glyph in run.glyphs() {
            if self.glyphs.len() >= MOST {
                return;
            }
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(text)) => text,
                None => continue,
            };
            let Some(first) = text.chars().next().filter(|c| !c.is_control()) else {
                continue;
            };
            let place = props.transform * glyph.transform();
            let origin = (place * Point::ZERO).to_vec2();
            let vector = |x: f64, y: f64| (place * Point::new(x, y)).to_vec2() - origin;
            let advance = match &**glyph {
                Glyph::Outline(glyph) => glyph.advance_width(),
                Glyph::Type3(glyph) => glyph.advance_width(),
            };
            let advance = vector(advance.unwrap_or(500.0).into(), 0.0);
            let size = vector(0.0, 1000.0).hypot();
            let length = advance.hypot();
            if !(size.is_finite() && length.is_finite() && size > 0.0) {
                continue;
            }
            let along = if length > 1e-6 {
                advance / length
            } else {
                Vec2::new(1.0, 0.0)
            };
            if first != ' ' && self.is_repeat(first, origin / size) {
                continue;
            }
            // Vowel points and accents stay with the letter they were drawn after.
            if is_mark(first)
                && let Some(last) = self.glyphs.last_mut()
            {
                last.text.push_str(&text);
                continue;
            }
            let start = origin.dot(along);
            self.glyphs.push(Placed {
                text,
                start,
                end: start + length,
                across: origin.cross(along),
                size,
                along,
            });
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {
        (self.watch)(0);
    }

    fn push_clip_path(&mut self, _: &ClipPath) {
        (self.watch)(0);
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'_>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
        (self.watch)(0);
    }

    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {
        (self.watch)(0);
    }

    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

fn lines(glyphs: Vec<Placed>) -> String {
    let mut lines: Vec<Vec<Placed>> = Vec::new();
    for glyph in glyphs {
        let same = lines
            .last()
            .and_then(|line| line.last())
            .is_some_and(|last| {
                last.along.dot(glyph.along) > 0.99
                    && (last.across - glyph.across).abs() < 0.4 * last.size.max(glyph.size)
            });
        match lines.last_mut() {
            Some(line) if same => line.push(glyph),
            _ => lines.push(vec![glyph]),
        }
    }
    let mut text = String::new();
    let mut before: Option<(f64, f64)> = None;
    for mut line in lines {
        line.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut visual: Vec<char> = Vec::with_capacity(line.len() + 8);
        let mut end = None;
        for glyph in &line {
            if let Some(end) = end {
                let gap = glyph.start - end;
                let space = visual.last().is_some_and(|c| c.is_whitespace());
                if gap > 1.5 * glyph.size {
                    // The next cell of a table, or the next column.
                    visual.push('\t');
                } else if gap > 0.2 * glyph.size && !space && glyph.text != " " {
                    visual.push(' ');
                }
            }
            visual.extend(glyph.text.chars());
            end = Some(glyph.end);
        }
        let line_text = plain(&logical(&visual));
        let line_text = line_text.trim();
        if line_text.is_empty() {
            continue;
        }
        let (across, size) = (line[0].across, line[0].size);
        if let Some((last, last_size)) = before {
            text.push('\n');
            if (across - last).abs() > 1.9 * size.max(last_size) {
                text.push('\n');
            }
        }
        before = Some((across, size));
        text.push_str(line_text);
    }
    text
}

/// Writes letters the way people type them. Many PDFs name the shape a letter has in its word, or "fi" as one letter,
/// and nobody would find such a word again by searching for it.
fn plain(text: &str) -> String {
    let normalizer = ComposingNormalizerBorrowed::new_nfkc();
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{FB00}'..='\u{FB4F}' | '\u{FB50}'..='\u{FDFF}' | '\u{FE80}'..='\u{FEFC}' => {
                out.extend(normalizer.normalize_iter(std::iter::once(c)));
            }
            c => out.push(c),
        }
    }
    out
}

/// Letters that are read from right to left: Hebrew, Arabic and their neighbours, and their presentation forms.
pub fn is_rtl(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
        && !c.is_numeric()
        && !is_mark(c)
}

fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}' | '\u{591}'..='\u{5C7}' | '\u{610}'..='\u{61A}'
        | '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{20D0}'..='\u{20F0}')
        && c != '\u{5BE}'
}

/// Turns characters as they stand on the page, from left to right, into the order in which they are read.
///
/// This undoes what a layout engine does (the Unicode bidirectional algorithm), closely enough for lines of text:
/// words, numbers and brackets. It is not exact for nested quotations in the other direction.
fn logical(visual: &[char]) -> String {
    let rtl = visual.iter().filter(|c| is_rtl(**c)).count();
    if rtl == 0 {
        return visual.iter().collect();
    }
    let ltr = |c: char| c.is_alphabetic() && !is_rtl(c) && !is_mark(c);
    // The line's direction is what it ends with on both sides, or else what there is more of.
    let mut strong = visual.iter().filter(|c| is_rtl(**c) || ltr(**c));
    let ends = strong.clone().next().zip(strong.next_back());
    let within = ends.is_some_and(|(left, right)| is_rtl(*left) && is_rtl(*right));
    if within || rtl >= visual.iter().filter(|c| ltr(**c)).count() {
        return reversed(visual);
    }
    // A line that runs left to right, with a few words that don't.
    let mut out = String::new();
    let mut at = 0;
    while at < visual.len() {
        if !is_rtl(visual[at]) {
            out.push(visual[at]);
            at += 1;
            continue;
        }
        let rest = &visual[at..];
        let stop = rest.iter().position(|c| ltr(*c)).unwrap_or(rest.len());
        let len = rest[..stop].iter().rposition(|c| is_rtl(*c)).unwrap_or(0) + 1;
        out.push_str(&reversed(&rest[..len]));
        at += len;
    }
    out
}

/// Reads a stretch from its right end, but words of the other direction and numbers in it from their left.
fn reversed(visual: &[char]) -> String {
    let mut out = String::with_capacity(visual.len() * 2);
    let mut end = visual.len();
    while end > 0 {
        let c = visual[end - 1];
        if !c.is_alphanumeric() || is_rtl(c) {
            out.push(mirrored(c));
            end -= 1;
            continue;
        }
        // Back to where this word or number starts, over spaces between words but not between numbers.
        let mut start = end - 1;
        let mut at = start;
        while at > 0 {
            let c = visual[at - 1];
            let joins = if c.is_alphanumeric() {
                !is_rtl(c)
            } else if c.is_whitespace() {
                let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphabetic());
                word(visual.get(start)) && word(at.checked_sub(2).and_then(|i| visual.get(i)))
            } else {
                !matches!(
                    c,
                    '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '"' | '\t'
                )
            };
            if !joins {
                break;
            }
            at -= 1;
            if visual[at].is_alphanumeric() || is_mark(visual[at]) {
                start = at;
            }
        }
        out.extend(&visual[start..end]);
        end = start;
    }
    out
}

fn mirrored(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(visual: &str) -> String {
        logical(&visual.chars().collect::<Vec<_>>())
    }

    #[test]
    fn right_to_left_lines() {
        assert_eq!(read("Plain text (2026)"), "Plain text (2026)");
        assert_eq!(read("םולש"), "שלום");
        // Numbers keep their order, and words stand from right to left.
        assert_eq!(read("3 ךותמ 1 דומע"), "עמוד 1 מתוך 3");
        assert_eq!(read("41,844.83 :כ\"הס"), "סה\"כ: 41,844.83");
        assert_eq!(read("(12.3.2026) ךיראת"), "תאריך (12.3.2026)");
        // English inside Hebrew, and Hebrew inside English.
        assert_eq!(
            read("הנכות Visual Studio Code םושייב"),
            "ביישום Visual Studio Code תוכנה"
        );
        assert_eq!(
            read("The word םולש means peace"),
            "The word שלום means peace"
        );
        assert_eq!(read("Signed by יול הנד today"), "Signed by דנה לוי today");
    }

    #[test]
    fn letters_lose_their_shapes() {
        // "Salam" in the shapes its letters have in the word, with lam and alef drawn as one.
        assert_eq!(plain("\u{FEB3}\u{FEFC}\u{FEE1}"), "سلام");
        assert_eq!(plain("e\u{FB03}cient \u{FB01}le"), "efficient file");
        assert_eq!(plain("\u{FB2A}לום"), "ש\u{5C1}לום");
        assert_eq!(plain("Übergröße m² ½"), "Übergröße m² ½");
    }

    fn glyph(text: &str, x: f64, y: f64) -> Placed {
        Placed {
            text: text.into(),
            start: x,
            end: x + 5.0,
            across: y,
            size: 10.0,
            along: Vec2::new(1.0, 0.0),
        }
    }

    #[test]
    fn glyphs_become_lines() {
        let at = [
            ("a", 0.0, 0.0),
            ("b", 5.0, 0.0),
            ("c", 13.0, 0.5),
            ("d", 60.0, 0.0),
            // Drawn from right to left: position decides.
            ("ב", 5.0, 12.0),
            ("א", 10.0, 12.0),
            ("e", 0.0, 50.0),
        ];
        let glyphs = at.map(|(text, x, y)| glyph(text, x, y)).into();
        assert_eq!(lines(glyphs), "ab c\td\nאב\n\ne");
        assert_eq!(lines(Vec::new()), "");
    }
}
