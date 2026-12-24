//! Paragraphs with DirectWrite: line breaks, both writing directions, bullets, indents, tabs, columns.
//!
//! One paragraph is one DirectWrite layout, or two when its first line is indented differently from the rest, which
//! a layout cannot express. Lengths are points; one DirectWrite unit is one point, and the canvas scales the result.

use std::{ffi::c_void, ops::Range, sync::Arc};

use windows::Win32::Graphics::{
    Direct2D::{D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, ID2D1Brush},
    DirectWrite::{
        DWRITE_BREAK_CONDITION, DWRITE_BREAK_CONDITION_CAN_BREAK,
        DWRITE_BREAK_CONDITION_MAY_NOT_BREAK, DWRITE_BREAK_CONDITION_NEUTRAL,
        DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_LINE_GAP_USAGE_DEFAULT, DWRITE_FONT_STYLE_ITALIC,
        DWRITE_FONT_WEIGHT, DWRITE_HIT_TEST_METRICS, DWRITE_INLINE_OBJECT_METRICS,
        DWRITE_LINE_METRICS, DWRITE_LINE_SPACING, DWRITE_LINE_SPACING_METHOD_PROPORTIONAL,
        DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_OVERHANG_METRICS, DWRITE_PIXEL_GEOMETRY_FLAT,
        DWRITE_READING_DIRECTION_RIGHT_TO_LEFT, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
        DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_JUSTIFIED,
        DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
        DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
        DWriteCreateFactory, IDWriteFactory, IDWriteInlineObject, IDWriteInlineObject_Impl,
        IDWriteRenderingParams, IDWriteTextLayout, IDWriteTextLayout3, IDWriteTextRenderer,
    },
};
use windows_core::{BOOL, IUnknown, Interface, Ref, Result, implement, w};
use windows_numerics::Vector2;

use super::{
    canvas::Canvas,
    fonts::{Face, Fonts},
};
use crate::{
    api::Cancel,
    pptx::{
        color::Color,
        geometry::Rect,
        scene::{
            Align, Anchor, CharStyle, Gradient, Mark, Paragraph, Run, Shrink, Spacing, TabKind,
            TextBody,
        },
        text::{is_complex, is_east_asian},
    },
};

/// Wide enough that nothing wraps.
const ENDLESS: f32 = 100_000.0;
/// Raised text is drawn at two thirds of its size, as PowerPoint does.
const RAISED: f32 = 2.0 / 3.0;
/// Stands for a tab. DirectWrite gives a real tab its own width whatever object is put on it; this separator has the
/// same role in text of both directions and no such treatment.
const TAB: char = '\u{1F}';
/// More tabs than this in one paragraph take no room.
const MAX_TABS: usize = 64;
/// How small text may be drawn to fit its frame.
const SMALLEST: f32 = 0.4;
/// The same for text that PowerPoint fitted with another font, which cannot be as far off.
const SMALLEST_STORED: f32 = 0.7;

pub struct Typesetter {
    factory: IDWriteFactory,
    fonts: Fonts,
    rendering: IDWriteRenderingParams,
}

/// Text laid out in a frame's width, starting at 0, 0.
pub struct Set {
    pieces: Vec<Piece>,
    bullets: Vec<Bullet>,
    /// How far the text reaches from the left of the frame.
    left: f32,
    pub width: f32,
    pub height: f32,
    /// A font was replaced.
    replaced: bool,
}

/// One layout, at its place.
struct Piece {
    layout: Layout,
    x: f32,
    y: f32,
    /// How many of its lines count, from the first.
    lines: usize,
    /// Where columns cut it: the part of it to draw and by how much to move it.
    parts: Vec<Part>,
}

struct Part {
    dx: f32,
    dy: f32,
    /// Top and bottom of the lines shown, in the text's space before moving. `None` shows all.
    lines: Option<(f32, f32)>,
}

struct Bullet {
    drawing: BulletDrawing,
    x: f32,
    y: f32,
    /// The piece it stands before, whose first line it follows into another column.
    piece: usize,
}

enum BulletDrawing {
    Text(Layout),
    Picture(Arc<str>, f32),
}

/// A DirectWrite layout and what Direct2D has to know to draw it.
struct Layout {
    inner: IDWriteTextLayout,
    colors: Vec<(DWRITE_TEXT_RANGE, Option<Color>)>,
    gradients: Vec<(DWRITE_TEXT_RANGE, Arc<Gradient>)>,
    highlights: Vec<(DWRITE_TEXT_RANGE, Color)>,
    /// Layouts inside this one: raised text.
    nested: Vec<(IDWriteTextLayout, Option<Color>)>,
}

/// A paragraph's text as DirectWrite wants it.
struct Flat<'a> {
    text: Vec<u16>,
    spans: Vec<Span<'a>>,
}

/// A stretch in one style and one font.
struct Span<'a> {
    range: Range<usize>,
    style: &'a CharStyle,
    face: Arc<Face>,
}

fn range(range: &Range<usize>) -> DWRITE_TEXT_RANGE {
    DWRITE_TEXT_RANGE {
        startPosition: range.start as u32,
        length: range.len() as u32,
    }
}

impl Typesetter {
    pub fn new() -> Result<Typesetter> {
        // SAFETY: creates objects; no pointers of ours are involved.
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Typesetter {
                fonts: Fonts::new(&factory)?,
                // Even weight at every size and angle; the values are DirectWrite's defaults for grey text.
                rendering: factory.CreateCustomRenderingParams(
                    1.8,
                    0.5,
                    0.0,
                    DWRITE_PIXEL_GEOMETRY_FLAT,
                    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                )?,
                factory,
            })
        }
    }

    pub fn rendering(&self) -> &IDWriteRenderingParams {
        &self.rendering
    }

    /// Lays out text for a frame, smaller if it says so and would not fit. `None` if cancelled.
    pub fn fit(&self, body: &TextBody, frame: Rect, cancel: &Cancel) -> Result<Option<Set>> {
        let room = frame.height();
        let Some(mut set) = self.set_in(body, frame.width(), room, cancel)? else {
            return Ok(None);
        };
        let (slack, smallest) = match (body.shrink, set.replaced) {
            _ if body.columns.0 > 1 => return Ok(Some(set)),
            (Shrink::No, _) | (Shrink::Stored, false) => return Ok(Some(set)),
            // PowerPoint fitted the text, but with a font that is not here.
            (Shrink::Stored, true) => (1.02, SMALLEST_STORED),
            (Shrink::Wanted, true) => (1.02, SMALLEST),
            // PowerPoint stores no scale if the text fits, and measures it a little differently. Text that sticks out
            // by more than that comes from a program that never fitted it.
            (Shrink::Wanted, false) => (1.3, SMALLEST),
        };
        if set.height <= room * slack + 1.0 {
            return Ok(Some(set));
        }
        let mut scale = 1.0f32;
        for _ in 0..8 {
            if set.height <= room || scale <= smallest {
                break;
            }
            // Smaller text also breaks into fewer lines, so aim between too much and too little.
            let next = (room / set.height).max(0.25).powf(0.6);
            scale = (scale * next.min(0.97)).max(smallest);
            let smaller = self.set_in(&body.scaled(scale), frame.width(), room, cancel)?;
            let Some(smaller) = smaller else {
                return Ok(None);
            };
            set = smaller;
        }
        Ok(Some(set))
    }

    /// How large text is in a width.
    pub fn measure(&self, body: &TextBody, width: f32) -> Result<(f32, f32)> {
        let set = self.set_in(body, width, ENDLESS, &Cancel::new())?;
        Ok(set.map_or((0.0, 0.0), |set| (set.width, set.height)))
    }

    /// Lays out text in columns of a height. `None` if cancelled.
    fn set_in(
        &self,
        body: &TextBody,
        width: f32,
        height: f32,
        cancel: &Cancel,
    ) -> Result<Option<Set>> {
        let (count, gap) = body.columns;
        let column = ((width - gap * (count - 1) as f32) / count as f32).max(1.0);
        let mut set = Set {
            pieces: Vec::new(),
            bullets: Vec::new(),
            left: f32::MAX,
            width: 0.0,
            height: 0.0,
            replaced: false,
        };
        let mut y = 0.0;
        for (index, paragraph) in body.paragraphs.iter().enumerate() {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            // PowerPoint leaves out the space above the first paragraph and below the last.
            if index > 0 {
                y += space(paragraph.before, paragraph);
            }
            y = self.paragraph(paragraph, body.wrap, column, y, &mut set)?;
            if index + 1 < body.paragraphs.len() {
                y += space(paragraph.after, paragraph);
            }
        }
        set.height = y;
        let mut right = 0.0f32;
        for piece in &set.pieces {
            let metrics = piece.layout.metrics()?;
            set.left = set.left.min(piece.x + metrics.left);
            right = right.max(piece.x + metrics.left + metrics.width);
        }
        set.left = set.left.min(right);
        set.width = right - set.left.min(0.0);
        if count > 1 {
            set.flow(count, column + gap, height)?;
        }
        Ok(Some(set))
    }

    /// Adds a paragraph at `y` and returns where it ends.
    fn paragraph(
        &self,
        paragraph: &Paragraph,
        wrap: bool,
        width: f32,
        mut y: f32,
        set: &mut Set,
    ) -> Result<f32> {
        let flat = self.flatten(&paragraph.runs);
        set.replaced |= flat.spans.iter().any(|span| span.face.replaced);
        let all = 0..flat.text.len();
        let (margin, end) = (paragraph.margin, paragraph.margin_end);
        let inner = (width - margin - end).max(1.0);
        let bullet = match &paragraph.bullet {
            Some(bullet) => Some(self.bullet(bullet, paragraph)?),
            None => None,
        };
        // The first line starts at the indent. After a bullet, text starts at the margin, or right after a bullet
        // that is too wide for its place.
        let offset = match &bullet {
            Some((_, size)) => (paragraph.indent + size.0).max(0.0),
            None => paragraph.indent,
        };
        let mut place = Place {
            paragraph,
            wrap,
            width,
            lead: margin + offset,
            inner: (inner - offset).max(1.0),
        };

        let first = self.layout(&flat, all.clone(), &place)?;
        let lines = first.lines()?;
        let cut = lines.first().map_or(0, |line| line.length as usize);
        let first_piece = set.pieces.len();
        let baseline = lines.first().map_or(0.0, |line| line.baseline);
        let top = y;
        if offset.abs() > 0.01 && lines.len() > 1 && cut > 0 {
            let newline = lines[0].newlineLength as usize;
            y = if paragraph.align == Align::Justify && newline == 0 {
                // DirectWrite does not stretch a layout's last line, which this one would be on its own.
                set.push(first, place.x(), y, Some(lines[0].height))?
            } else {
                let line = self.layout(&flat, 0..cut - newline, &place)?;
                set.push(line, place.x(), y, None)?
            };
            place.lead = margin;
            place.inner = inner;
            let rest = self.layout(&flat, cut..all.end, &place)?;
            y = set.push(rest, place.x(), y, None)?;
        } else {
            y = set.push(first, place.x(), y, None)?;
        }

        if let Some((drawing, (size_x, bullet_baseline))) = bullet {
            // As far from the text as the indent says, wherever alignment put the text.
            let gap = offset - paragraph.indent;
            let piece = &set.pieces[first_piece];
            let (left, right) = piece.layout.first_line(&place)?;
            let x = if paragraph.rtl {
                piece.x + right + gap - size_x
            } else {
                piece.x + left - gap
            };
            set.bullets.push(Bullet {
                drawing,
                x,
                y: top + baseline - bullet_baseline,
                piece: first_piece,
            });
        }
        Ok(y)
    }

    /// Joins runs into one text, cut where the font has to change.
    fn flatten<'a>(&self, runs: &'a [Run]) -> Flat<'a> {
        let mut flat = Flat {
            text: Vec::new(),
            spans: Vec::new(),
        };
        // Spaces and punctuation take the font of the text before them, also across runs.
        let mut script = Script::Latin;
        for run in runs {
            let style = &run.style;
            let symbol = style.symbol.as_deref().map(|name| self.fonts.face(name));
            let mut span: Option<Script> = None;
            for c in run.text.chars() {
                script = match c {
                    c if symbol.is_some() && is_private(c) => Script::Symbol,
                    c if is_complex(c) => Script::Complex,
                    c if is_east_asian(c) => Script::EastAsian,
                    c if c.is_alphanumeric() || script == Script::Symbol => Script::Latin,
                    _ => script,
                };
                let start = flat.text.len();
                if span != Some(script) {
                    let face = match script {
                        Script::Latin => self.fonts.face(&style.latin),
                        Script::Complex => self.fonts.face(&style.complex),
                        Script::EastAsian => self.fonts.face(&style.east_asian),
                        Script::Symbol => match &symbol {
                            Some(face) => face.clone(),
                            None => self.fonts.face(&style.latin),
                        },
                    };
                    flat.spans.push(Span {
                        range: start..start,
                        style,
                        face,
                    });
                    span = Some(script);
                }
                let Some(current) = flat.spans.last_mut() else {
                    continue;
                };
                let c = match c {
                    '\u{2028}' => '\n',
                    '\t' => TAB,
                    c if current.face.symbol => in_symbol_font(c),
                    c => c,
                };
                let mut units = [0; 2];
                flat.text.extend_from_slice(c.encode_utf16(&mut units));
                current.range.end = flat.text.len();
            }
        }
        flat
    }

    /// Lays out a stretch of a paragraph.
    fn layout(&self, flat: &Flat<'_>, part: Range<usize>, place: &Place<'_>) -> Result<Layout> {
        let paragraph = place.paragraph;
        let mut layout = self.plain(
            flat,
            part.clone(),
            &paragraph.end,
            if place.wrap {
                place.inner
            } else {
                place.inner.max(1.0)
            },
        )?;
        let inner = &layout.inner;
        let align = match (paragraph.align, paragraph.rtl) {
            (Align::Left, false) | (Align::Right, true) => DWRITE_TEXT_ALIGNMENT_LEADING,
            (Align::Right, false) | (Align::Left, true) => DWRITE_TEXT_ALIGNMENT_TRAILING,
            (Align::Center, _) => DWRITE_TEXT_ALIGNMENT_CENTER,
            (Align::Justify, _) => DWRITE_TEXT_ALIGNMENT_JUSTIFIED,
        };
        let spacing = match paragraph.line {
            Spacing::Lines(share) if (share - 1.0).abs() > 0.001 => Some((
                DWRITE_LINE_SPACING_METHOD_PROPORTIONAL,
                share.clamp(0.05, 20.0),
                share.clamp(0.05, 20.0),
            )),
            Spacing::Lines(_) => None,
            Spacing::Points(points) => {
                let points = points.clamp(0.1, 2000.0);
                Some((DWRITE_LINE_SPACING_METHOD_UNIFORM, points, points * 0.8))
            }
        };
        // SAFETY: calls on a live layout; the structure outlives the call.
        unsafe {
            inner.SetTextAlignment(align)?;
            if paragraph.rtl {
                inner.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
            }
            inner.SetWordWrapping(if place.wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            if let Some((method, height, baseline)) = spacing {
                inner
                    .cast::<IDWriteTextLayout3>()?
                    .SetLineSpacing(&DWRITE_LINE_SPACING {
                        method,
                        height,
                        baseline,
                        leadingBefore: 0.0,
                        fontLineGapUsage: DWRITE_FONT_LINE_GAP_USAGE_DEFAULT,
                    })?;
            }
        }
        self.tabs(flat, part, place, &mut layout)?;
        Ok(layout)
    }

    /// A stretch of text in its fonts and sizes, without anything that belongs to a paragraph.
    fn plain(
        &self,
        flat: &Flat<'_>,
        part: Range<usize>,
        empty: &CharStyle,
        width: f32,
    ) -> Result<Layout> {
        let face = self.fonts.face(&empty.latin);
        let text = &flat.text[part.clone()];
        // SAFETY: the strings outlive the calls, and the layout keeps copies of what it needs.
        let inner = unsafe {
            let format = self.factory.CreateTextFormat(
                &face.family,
                None,
                DWRITE_FONT_WEIGHT(face.weight),
                face.style,
                face.stretch,
                empty.size.clamp(0.5, 4000.0),
                w!(""),
            )?;
            self.factory
                .CreateTextLayout(text, &format, width, ENDLESS)?
        };
        let mut layout = Layout {
            inner,
            colors: Vec::new(),
            gradients: Vec::new(),
            highlights: Vec::new(),
            nested: Vec::new(),
        };
        for span in &flat.spans {
            let start = span.range.start.max(part.start);
            let end = span.range.end.min(part.end);
            if start >= end {
                continue;
            }
            let place = range(&(start - part.start..end - part.start));
            let style = span.style;
            layout.style(place, style, &span.face, style.size)?;
            if let Some(color) = style.highlight {
                layout.highlights.push((place, color));
            }
            if style.raise == 0.0 {
                layout.colors.push((place, style.color));
                if let Some(gradient) = &style.gradient {
                    layout.gradients.push((place, gradient.clone()));
                }
                continue;
            }
            // Raised text is a small layout inside the large one, because DirectWrite has no baseline to shift.
            let words = &flat.text[start..end];
            // SAFETY: as above.
            let raised = unsafe {
                self.factory
                    .CreateTextLayout(words, &layout.inner, ENDLESS, ENDLESS)?
            };
            let mut small = Layout {
                inner: raised,
                colors: Vec::new(),
                gradients: Vec::new(),
                highlights: Vec::new(),
                nested: Vec::new(),
            };
            let whole = range(&(0..words.len()));
            small.style(whole, style, &span.face, style.size * RAISED)?;
            // SAFETY: as above; the object is reference counted and the layout holds on to it.
            unsafe {
                small
                    .inner
                    .SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                small.inner.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let metrics = small.metrics()?;
                let baseline = small.lines()?.first().map_or(0.0, |line| line.baseline);
                let object: IDWriteInlineObject = Raised {
                    layout: small.inner.clone(),
                    width: metrics.widthIncludingTrailingWhitespace,
                    height: metrics.height,
                    baseline: baseline + style.raise * style.size,
                }
                .into();
                layout.inner.SetInlineObject(&object, place)?;
            }
            layout.nested.push((small.inner, style.color));
        }
        Ok(layout)
    }

    /// Gives every tab the width that takes the text after it to its stop.
    fn tabs(
        &self,
        flat: &Flat<'_>,
        part: Range<usize>,
        place: &Place<'_>,
        layout: &mut Layout,
    ) -> Result<()> {
        let paragraph = place.paragraph;
        let tabs = (part.clone())
            .filter(|i| flat.text[*i] == TAB as u16)
            .take(MAX_TABS);
        for at in tabs {
            // Measured from the frame's leading edge, where stops are.
            let x = layout.leading_edge(at - part.start, place)?;
            let custom = paragraph
                .tabs
                .iter()
                .copied()
                .filter(|(stop, _)| *stop > x + 0.05)
                .min_by(|a, b| a.0.total_cmp(&b.0));
            // The margin is a stop too: a first line that hangs out reaches it with a tab.
            let margin =
                (paragraph.margin > x + 0.05).then_some((paragraph.margin, TabKind::Start));
            let step = paragraph.tab.max(1.0);
            let (stop, kind) = [custom, margin]
                .into_iter()
                .flatten()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or((((x + 0.05) / step).floor() * step + step, TabKind::Start));
            let after = match kind {
                TabKind::Start => 0.0,
                TabKind::Center | TabKind::End => {
                    let from = at + 1;
                    let to = (from..part.end)
                        .find(|i| [TAB as u16, u16::from(b'\n')].contains(&flat.text[*i]))
                        .unwrap_or(part.end);
                    let words = self.plain(flat, from..to, &paragraph.end, ENDLESS)?;
                    let width = words.metrics()?.width;
                    if kind == TabKind::Center {
                        width / 2.0
                    } else {
                        width
                    }
                }
            };
            let object: IDWriteInlineObject = Gap((stop - x - after).max(0.0)).into();
            // SAFETY: a live layout and object; the layout holds on to the object.
            unsafe {
                layout
                    .inner
                    .SetInlineObject(&object, range(&(at - part.start..at - part.start + 1)))?;
            }
        }
        Ok(())
    }

    /// A bullet ready to draw, its width and its baseline.
    fn bullet(
        &self,
        bullet: &crate::pptx::scene::Bullet,
        paragraph: &Paragraph,
    ) -> Result<(BulletDrawing, (f32, f32))> {
        let (text, font) = match &bullet.mark {
            // A symbol font has nothing to show for a character that is not one of its own.
            Mark::Text(text, font)
                if self.fonts.face(font).symbol
                    && !text.chars().all(|c| c < '\u{100}' || is_private(c)) =>
            {
                (text, &Arc::from("Segoe UI Symbol"))
            }
            Mark::Text(text, font) => (text, font),
            Mark::Picture(part) => {
                let side = bullet.size * 0.8;
                return Ok((BulletDrawing::Picture(part.clone(), side), (side, side)));
            }
        };
        let first = paragraph
            .runs
            .first()
            .map_or(&paragraph.end, |run| &run.style);
        let run = Run {
            text: text.clone(),
            style: CharStyle {
                latin: font.clone(),
                complex: font.clone(),
                east_asian: font.clone(),
                symbol: None,
                size: bullet.size,
                underline: false,
                strike: false,
                raise: 0.0,
                spacing: 0.0,
                color: bullet.color,
                gradient: None,
                highlight: None,
                ..first.clone()
            },
        };
        let flat = self.flatten(std::slice::from_ref(&run));
        let layout = self.plain(&flat, 0..flat.text.len(), &run.style, ENDLESS)?;
        if paragraph.rtl {
            // "1." belongs with its period on the left.
            // SAFETY: a call on a live layout. Its width is set to that of the text, or right-to-left text would
            // start at the far end.
            unsafe {
                layout
                    .inner
                    .SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
                let width = layout.metrics()?.widthIncludingTrailingWhitespace;
                layout.inner.SetMaxWidth(width + 0.5)?;
            }
        }
        let width = layout.metrics()?.widthIncludingTrailingWhitespace;
        let baseline = layout.lines()?.first().map_or(0.0, |line| line.baseline);
        Ok((BulletDrawing::Text(layout), (width, baseline)))
    }
}

/// Where a layout goes, for what is measured from the frame's sides.
struct Place<'a> {
    paragraph: &'a Paragraph,
    wrap: bool,
    /// Of the frame.
    width: f32,
    /// From the frame's leading edge to where lines start.
    lead: f32,
    /// Of the layout.
    inner: f32,
}

impl Place<'_> {
    /// The layout's left edge.
    fn x(&self) -> f32 {
        if self.paragraph.rtl {
            self.width - self.lead - self.inner
        } else {
            self.lead
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Complex,
    EastAsian,
    Symbol,
}

/// The size of the space above or below a paragraph. A share is of its line height.
fn space(spacing: Spacing, paragraph: &Paragraph) -> f32 {
    match spacing {
        Spacing::Points(points) => points,
        Spacing::Lines(share) => {
            let size = paragraph
                .runs
                .iter()
                .map(|run| run.style.size)
                .fold(0.0, f32::max);
            share * 1.2 * if size > 0.0 { size } else { paragraph.end.size }
        }
    }
}

/// Whether a character is at a symbol font's own codes.
fn is_private(c: char) -> bool {
    ('\u{F000}'..='\u{F0FF}').contains(&c)
}

/// Symbol fonts keep their pictures in a private block. Files name them there or by the letter on the same key.
fn in_symbol_font(c: char) -> char {
    match u32::from(c) {
        code @ 0x21..=0xFF => char::from_u32(0xF000 + code).unwrap_or(c),
        _ => c,
    }
}

impl Layout {
    fn style(
        &mut self,
        place: DWRITE_TEXT_RANGE,
        style: &CharStyle,
        face: &Face,
        size: f32,
    ) -> Result<()> {
        let inner = &self.inner;
        // SAFETY: calls on a live layout; the strings outlive them.
        unsafe {
            inner.SetFontFamilyName(&face.family, place)?;
            inner.SetFontSize(size.clamp(0.5, 4000.0), place)?;
            let weight = if style.bold {
                face.weight.max(700)
            } else {
                face.weight
            };
            inner.SetFontWeight(DWRITE_FONT_WEIGHT(weight), place)?;
            inner.SetFontStretch(face.stretch, place)?;
            let slant = if style.italic {
                DWRITE_FONT_STYLE_ITALIC
            } else {
                face.style
            };
            inner.SetFontStyle(slant, place)?;
            inner.SetUnderline(style.underline, place)?;
            inner.SetStrikethrough(style.strike, place)?;
            if style.spacing != 0.0 {
                inner.cast::<IDWriteTextLayout3>()?.SetCharacterSpacing(
                    0.0,
                    style.spacing,
                    0.0,
                    place,
                )?;
            }
        }
        Ok(())
    }

    fn metrics(&self) -> Result<DWRITE_TEXT_METRICS> {
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: a live layout writes to a local.
        unsafe { self.inner.GetMetrics(&mut metrics)? };
        Ok(metrics)
    }

    fn lines(&self) -> Result<Vec<DWRITE_LINE_METRICS>> {
        let count = self.metrics()?.lineCount;
        let mut lines = vec![DWRITE_LINE_METRICS::default(); count as usize];
        let mut found = 0;
        // SAFETY: the buffer has room for as many lines as its length says.
        unsafe { self.inner.GetLineMetrics(Some(&mut lines), &mut found)? };
        Ok(lines)
    }

    /// The boxes around a stretch of text.
    fn boxes(&self, place: DWRITE_TEXT_RANGE) -> Result<Vec<Rect>> {
        let mut found = 0;
        let mut boxes = vec![DWRITE_HIT_TEST_METRICS::default(); 16];
        for _ in 0..2 {
            // SAFETY: the buffer has room for as many boxes as its length says.
            let result = unsafe {
                self.inner.HitTestTextRange(
                    place.startPosition,
                    place.length,
                    0.0,
                    0.0,
                    Some(&mut boxes),
                    &mut found,
                )
            };
            match result {
                Ok(()) => break,
                // Too small: `found` says how many there are.
                Err(_) if found as usize > boxes.len() => {
                    boxes.resize(found as usize, DWRITE_HIT_TEST_METRICS::default());
                }
                Err(error) => return Err(error),
            }
        }
        boxes.truncate(found as usize);
        Ok(boxes
            .iter()
            .map(|m| Rect::sized(m.left, m.top, m.width, m.height))
            .collect())
    }

    /// How far a character is from the frame's leading edge.
    fn leading_edge(&self, at: usize, place: &Place<'_>) -> Result<f32> {
        let (mut x, mut y) = (0.0, 0.0);
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: a live layout writes to locals.
        unsafe {
            self.inner
                .HitTestTextPosition(at as u32, false, &mut x, &mut y, &mut metrics)?;
        }
        Ok(if place.paragraph.rtl {
            place.width - (place.x() + x)
        } else {
            place.x() + x
        })
    }

    /// Left and right end of the first line.
    fn first_line(&self, place: &Place<'_>) -> Result<(f32, f32)> {
        let width = self.metrics()?.layoutWidth;
        let leading = match place.paragraph.align {
            Align::Left => !place.paragraph.rtl,
            Align::Right => place.paragraph.rtl,
            Align::Justify => true,
            Align::Center => false,
        };
        let length = self.lines()?.first().map_or(0, |line| line.length);
        if leading || length == 0 {
            return Ok((0.0, width));
        }
        let boxes = self.boxes(DWRITE_TEXT_RANGE {
            startPosition: 0,
            length,
        })?;
        Ok(boxes
            .iter()
            .filter(|b| b.width() > 0.0)
            .map(|b| (b.l, b.r))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            .unwrap_or((0.0, width)))
    }

    /// Draws with the layout's corner at a place in the canvas's current space.
    fn draw(&self, canvas: &Canvas<'_>, x: f32, y: f32) -> Result<()> {
        for (place, color) in &self.highlights {
            let brush = canvas.solid(*color)?;
            for b in self.boxes(*place)? {
                canvas.paint_rect(Rect::new(b.l + x, b.t + y, b.r + x, b.b + y), &brush);
            }
        }
        let brush = |color: Option<Color>| -> Result<ID2D1Brush> {
            canvas.solid(color.unwrap_or(Color::BLACK.alpha(0.0)))
        };
        let plain = brush(Some(Color::BLACK))?;
        // SAFETY: brushes and layouts are alive, and the brushes were made for the target that draws them.
        unsafe {
            for (place, color) in &self.colors {
                self.inner.SetDrawingEffect(&brush(*color)?, *place)?;
            }
            for (place, gradient) in &self.gradients {
                let all = |a: Rect, b: Rect| {
                    Rect::new(a.l.min(b.l), a.t.min(b.t), a.r.max(b.r), a.b.max(b.b))
                };
                if let Some(b) = self.boxes(*place)?.into_iter().reduce(all) {
                    let over = Rect::new(b.l + x, b.t + y, b.r + x, b.b + y);
                    let brush = canvas.gradient_over(gradient, over)?;
                    self.inner.SetDrawingEffect(&brush, *place)?;
                }
            }
            for (nested, color) in &self.nested {
                let all = DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: u32::MAX,
                };
                nested.SetDrawingEffect(&brush(*color)?, all)?;
            }
            canvas.target.DrawTextLayout(
                Vector2 { X: x, Y: y },
                &self.inner,
                &plain,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(())
    }
}

impl Set {
    /// Adds a layout at `y` and returns where it ends. With `first_line`, its height, only that line shows.
    fn push(&mut self, layout: Layout, x: f32, y: f32, first_line: Option<f32>) -> Result<f32> {
        let height = match first_line {
            Some(height) => height,
            None => layout.metrics()?.height,
        };
        self.pieces.push(Piece {
            layout,
            x,
            y,
            lines: if first_line.is_some() { 1 } else { usize::MAX },
            parts: vec![Part {
                dx: 0.0,
                dy: 0.0,
                // Nothing is above the first line that its accents could run into.
                lines: first_line.map(|height| (y - height, y + height)),
            }],
        });
        Ok(y + height)
    }

    /// Breaks one long column into several, line by line.
    fn flow(&mut self, columns: u32, step: f32, height: f32) -> Result<()> {
        let mut column = 0;
        // Where the current column starts in the long one.
        let mut start = 0.0f32;
        let mut tallest = 0.0f32;
        for piece in &mut self.pieces {
            let part = |column: u32, start: f32, from: f32, to: f32| Part {
                dx: column as f32 * step,
                dy: -start,
                lines: Some((from, to)),
            };
            piece.parts.clear();
            let mut from = piece.y;
            let mut y = piece.y;
            for line in piece.layout.lines()?.into_iter().take(piece.lines) {
                let bottom = y + line.height;
                if bottom - start > height + 0.5 && y > start && column + 1 < columns {
                    if y > from {
                        piece.parts.push(part(column, start, from, y));
                    }
                    column += 1;
                    (start, from) = (y, y);
                }
                y = bottom;
                tallest = tallest.max(y - start);
            }
            piece.parts.push(part(column, start, from, y));
        }
        self.height = tallest;
        self.width += (columns - 1) as f32 * step;
        Ok(())
    }

    /// Draws the text in its frame, in the canvas's current space.
    pub fn draw(&self, canvas: &Canvas<'_>, frame: Rect, body: &TextBody) -> Result<()> {
        let mut x = frame.l;
        if body.center_block && body.columns.0 == 1 {
            let width = self.width + self.left.min(0.0) - self.left;
            x += (frame.width() - width) / 2.0 - self.left;
        }
        let room = frame.height() - self.height;
        let y = frame.t
            + match body.anchor {
                Anchor::Top => 0.0,
                Anchor::Middle => room / 2.0,
                Anchor::Bottom => room,
            };
        for piece in &self.pieces {
            for part in &piece.parts {
                let at = (x + piece.x + part.dx, y + piece.y + part.dy);
                let Some((top, bottom)) = part.lines else {
                    piece.layout.draw(canvas, at.0, at.1)?;
                    continue;
                };
                let (top, bottom) = (y + top + part.dy, y + bottom + part.dy);
                canvas.clip(Rect::new(-ENDLESS, top, ENDLESS, bottom));
                let drawn = piece.layout.draw(canvas, at.0, at.1);
                canvas.unclip();
                drawn?;
            }
        }
        for bullet in &self.bullets {
            let part = self.pieces.get(bullet.piece).and_then(|p| p.parts.first());
            let (dx, dy) = part.map_or((0.0, 0.0), |part| (part.dx, part.dy));
            let (x, y) = (x + bullet.x + dx, y + bullet.y + dy);
            match &bullet.drawing {
                BulletDrawing::Text(layout) => layout.draw(canvas, x, y)?,
                BulletDrawing::Picture(part, side) => {
                    canvas.stamp(part, Rect::sized(x, y, *side, *side))?;
                }
            }
        }
        Ok(())
    }
}

/// A stretch of nothing: a tab.
#[implement(IDWriteInlineObject)]
struct Gap(f32);

impl IDWriteInlineObject_Impl for Gap_Impl {
    fn Draw(
        &self,
        _context: *const c_void,
        _renderer: Ref<IDWriteTextRenderer>,
        _x: f32,
        _y: f32,
        _sideways: BOOL,
        _rtl: BOOL,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn GetMetrics(&self) -> Result<DWRITE_INLINE_OBJECT_METRICS> {
        Ok(DWRITE_INLINE_OBJECT_METRICS {
            width: self.0,
            ..DWRITE_INLINE_OBJECT_METRICS::default()
        })
    }

    fn GetOverhangMetrics(&self) -> Result<DWRITE_OVERHANG_METRICS> {
        Ok(DWRITE_OVERHANG_METRICS::default())
    }

    fn GetBreakConditions(
        &self,
        before: *mut DWRITE_BREAK_CONDITION,
        after: *mut DWRITE_BREAK_CONDITION,
    ) -> Result<()> {
        // SAFETY: DirectWrite passes two places to write to.
        unsafe {
            before.write(DWRITE_BREAK_CONDITION_NEUTRAL);
            after.write(DWRITE_BREAK_CONDITION_CAN_BREAK);
        }
        Ok(())
    }
}

/// Text above or below the line, as in m² and H₂O.
#[implement(IDWriteInlineObject)]
struct Raised {
    layout: IDWriteTextLayout,
    width: f32,
    height: f32,
    /// From its top to the line's baseline.
    baseline: f32,
}

impl IDWriteInlineObject_Impl for Raised_Impl {
    fn Draw(
        &self,
        context: *const c_void,
        renderer: Ref<IDWriteTextRenderer>,
        x: f32,
        y: f32,
        _sideways: BOOL,
        _rtl: BOOL,
        _effect: Ref<IUnknown>,
    ) -> Result<()> {
        // SAFETY: passes DirectWrite's own context and renderer on, for the length of this call.
        unsafe { self.layout.Draw(Some(context), renderer.ok()?, x, y) }
    }

    fn GetMetrics(&self) -> Result<DWRITE_INLINE_OBJECT_METRICS> {
        Ok(DWRITE_INLINE_OBJECT_METRICS {
            width: self.width,
            height: self.height,
            baseline: self.baseline,
            supportsSideways: BOOL(0),
        })
    }

    fn GetOverhangMetrics(&self) -> Result<DWRITE_OVERHANG_METRICS> {
        Ok(DWRITE_OVERHANG_METRICS::default())
    }

    fn GetBreakConditions(
        &self,
        before: *mut DWRITE_BREAK_CONDITION,
        after: *mut DWRITE_BREAK_CONDITION,
    ) -> Result<()> {
        // SAFETY: DirectWrite passes two places to write to.
        unsafe {
            before.write(DWRITE_BREAK_CONDITION_MAY_NOT_BREAK);
            after.write(DWRITE_BREAK_CONDITION_NEUTRAL);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pptx::{
        text::{label, plain_style},
        theme::Theme,
    };

    fn body(words: &str, font: &str, shrink: Shrink) -> TextBody {
        let mut style = plain_style(&Theme::new(None), 20.0, Color::BLACK);
        style.latin = font.into();
        TextBody {
            shrink,
            ..label(words, style, Align::Left, true)
        }
    }

    #[test]
    fn autofit_that_powerpoint_did_is_left_alone() {
        let type_ = Typesetter::new().unwrap();
        let cancel = Cancel::new();
        // Four lines in a frame for three.
        let words = "One\u{2028}Two\u{2028}Three\u{2028}Four";
        let height = |font: &str, shrink| {
            let frame = Rect::new(0.0, 0.0, 300.0, 60.0);
            let set = type_.fit(&body(words, font, shrink), frame, &cancel);
            set.unwrap().unwrap().height
        };
        let whole = height("Arial", Shrink::No);
        assert!(whole > 85.0, "{whole}");
        assert_eq!(height("Arial", Shrink::Stored), whole);
        assert!(height("Arial", Shrink::Wanted) <= 60.5);
        // With another font the stored scale is only a start.
        assert!(height("No Such Font", Shrink::Stored) < whole);
    }

    #[test]
    fn long_text_stops_when_cancelled() {
        let type_ = Typesetter::new().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let frame = Rect::new(0.0, 0.0, 300.0, 60.0);
        let set = type_.fit(&body("Text", "Arial", Shrink::Wanted), frame, &cancel);
        assert!(set.unwrap().is_none());
    }

    #[test]
    fn an_indented_first_line_is_justified_too() {
        let type_ = Typesetter::new().unwrap();
        let mut body = body(&"some words to fill lines ".repeat(8), "Arial", Shrink::No);
        body.paragraphs[0].align = Align::Justify;
        let plain = type_.measure(&body, 300.0).unwrap();
        body.paragraphs[0].indent = 40.0;
        let set = type_
            .set_in(&body, 300.0, ENDLESS, &Cancel::new())
            .unwrap()
            .unwrap();
        let [first, rest] = &set.pieces[..] else {
            panic!()
        };
        assert_eq!((first.x, first.lines), (40.0, 1));
        assert_eq!(rest.x, 0.0);
        let line = first.layout.lines().unwrap()[0].height;
        assert!((rest.y - line).abs() < 0.01);
        assert!((set.height - plain.1).abs() <= line + 0.01);
    }
}
