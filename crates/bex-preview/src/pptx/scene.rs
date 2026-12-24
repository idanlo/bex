//! What a slide comes down to: shapes and text at their places, every colour and font decided.
//!
//! Lengths are points (1/72 inch), angles degrees clockwise. Nothing here refers back to the deck except pictures,
//! which are named by their part and decoded when they are drawn, at the size they are drawn.

use std::sync::Arc;

use super::{
    color::Color,
    geometry::{Arrow, Matrix, Outline, Rect},
};

/// A slide ready to draw.
#[derive(Debug, Default)]
pub struct Scene {
    /// Width and height.
    pub size: (f32, f32),
    pub background: Fill,
    /// From back to front.
    pub items: Vec<Item>,
    pub title: Option<Arc<str>>,
    /// Everything readable, in the order of the slide's shapes, a line per paragraph.
    pub text: String,
    /// Something was left out or drawn as a stand-in.
    pub simplified: bool,
}

/// One thing on a slide.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // most items are shapes, so a box around them would save nothing
pub enum Item {
    Shape(Shape),
    Text(TextBox),
    /// A box of a table. Its edges fall on whole pixels, or a hairline of what is behind them would show between two
    /// neighbours: smooth edges that meet cover their pixel only in part.
    Cell(Rect, Fill),
    /// What follows shows only inside this part of the slide, until the next one of these. `None` ends that.
    Clip(Option<Rect>),
}

/// Outlines with a fill and a line.
#[derive(Debug)]
pub struct Shape {
    /// From the shape's own space, whose origin is its top left corner, to the slide.
    pub matrix: Matrix,
    pub size: (f32, f32),
    pub outlines: Vec<Outline>,
    pub fill: Fill,
    pub stroke: Option<Stroke>,
    pub shadow: Option<Shadow>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Fill {
    #[default]
    None,
    Solid(Color),
    Gradient(Gradient),
    Picture(Picture),
    Pattern {
        front: Color,
        back: Color,
        /// The preset's name.
        name: Box<str>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    /// Position from 0 to 1, in order.
    pub stops: Vec<(f32, Color)>,
    pub kind: GradientKind,
    /// It keeps its direction when the shape is turned.
    pub level: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    /// Along a direction in degrees. `scaled`: the direction leans with the shape's proportions.
    Linear { angle: f32, scaled: bool },
    /// Outwards from a rectangle inside the shape, given as fractions of the shape.
    Path { from: Rect },
}

/// A picture as a fill.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// The part that holds it.
    pub part: Arc<str>,
    /// The part of the picture that is used, as fractions from each side. Negative values add empty space.
    pub crop: Rect,
    pub fit: Fit,
    pub opacity: f32,
    /// What happens to its colours, in this order.
    pub recolor: Vec<Recolor>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Recolor {
    Grey,
    /// Lighter and with less contrast for text on top, or the other way round. Both from -1 to 1.
    Light {
        bright: f32,
        contrast: f32,
    },
    /// Between two colours, by how bright the picture is.
    Duotone(Color, Color),
    /// White where it is at least this bright, else black.
    TwoLevels(f32),
    /// One colour becomes another. That is how somebody makes the paper around a logo transparent.
    Swap(Color, Color),
}

impl Recolor {
    /// Changes pixels of blue, green, red and alpha, premultiplied.
    pub fn apply(self, pixels: &mut [u8]) {
        let bytes = |c: Color| [c.b, c.g, c.r, c.a].map(|v| (v * 255.0).round() as u8);
        match self {
            Recolor::Grey => per_pixel(pixels, |pixel| {
                let light = brightness(pixel);
                pixel[..3].fill(light);
            }),
            Recolor::Light { bright, contrast } => {
                // Half of the brightness before and half after the contrast is how PowerPoint's own result comes out.
                let slope = if contrast >= 0.0 {
                    128.0 / (128.0 - 127.0 * contrast)
                } else {
                    (128.0 + 127.0 * contrast) / 128.0
                };
                let half = bright * 127.5;
                let table: [u8; 256] = std::array::from_fn(|v| {
                    ((v as f32 + half - 128.0) * slope + 128.0 + half).round() as u8
                });
                per_pixel(pixels, |pixel| {
                    for v in &mut pixel[..3] {
                        *v = table[usize::from(*v)];
                    }
                });
            }
            Recolor::Duotone(dark, light) => {
                let table: [[u8; 4]; 256] = std::array::from_fn(|v| {
                    let share = v as f32 / 255.0;
                    let mix = |from: f32, to: f32| from + (to - from) * share;
                    bytes(Color {
                        r: mix(dark.r, light.r),
                        g: mix(dark.g, light.g),
                        b: mix(dark.b, light.b),
                        a: 1.0,
                    })
                });
                per_pixel(pixels, |pixel| {
                    let new = table[usize::from(brightness(pixel))];
                    pixel[..3].copy_from_slice(&new[..3]);
                });
            }
            Recolor::TwoLevels(least) => {
                let least = (least * 255.0).round();
                per_pixel(pixels, |pixel| {
                    let white = f32::from(brightness(pixel)) >= least;
                    pixel[..3].fill(if white { 255 } else { 0 });
                });
            }
            Recolor::Swap(from, to) => {
                let (from, to) = (bytes(from), bytes(to));
                per_pixel(pixels, |pixel| {
                    // Scaling and JPEG move a plain colour a little.
                    if (0..3).all(|i| pixel[i].abs_diff(from[i]) <= 3) {
                        pixel[..3].copy_from_slice(&to[..3]);
                        pixel[3] = scale(pixel[3], to[3]);
                    }
                });
            }
        }
    }
}

/// Calls `change` with each pixel's colours as they are without the alpha.
fn per_pixel(pixels: &mut [u8], mut change: impl FnMut(&mut [u8; 4])) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 {
            continue;
        }
        if alpha < 255 {
            for v in &mut pixel[..3] {
                *v = (u32::from(*v) * 255 / u32::from(alpha)).min(255) as u8;
            }
        }
        change(pixel);
        let alpha = pixel[3];
        if alpha < 255 {
            for v in &mut pixel[..3] {
                *v = scale(*v, alpha);
            }
        }
    }
}

fn scale(v: u8, by: u8) -> u8 {
    ((u32::from(v) * u32::from(by) + 127) / 255) as u8
}

fn brightness(pixel: &[u8; 4]) -> u8 {
    let [b, g, r] = [pixel[0], pixel[1], pixel[2]].map(u32::from);
    ((r * 54 + g * 183 + b * 19) / 256) as u8
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// Over the shape's box, moved in from each side by these fractions.
    Stretch(Rect),
    /// Repeated.
    Tile {
        offset: (f32, f32),
        scale: (f32, f32),
        /// Which corner or edge the first tile sits on, as fractions of the box.
        align: (f32, f32),
        flip: (bool, bool),
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub fill: Fill,
    pub width: f32,
    /// Lengths of dashes and gaps as multiples of the width. Empty for a solid line.
    pub dash: Vec<f32>,
    pub cap: Cap,
    pub join: Join,
    pub head: Arrow,
    pub tail: Arrow,
    /// Two thin lines with a gap between them, together as wide as `width`.
    pub double: bool,
}

impl Stroke {
    pub fn solid(color: Color, width: f32) -> Stroke {
        Stroke {
            fill: Fill::Solid(color),
            width,
            dash: Vec::new(),
            cap: Cap::Flat,
            join: Join::Round,
            head: Arrow::default(),
            tail: Arrow::default(),
            double: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    Flat,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    Round,
    Bevel,
    Miter,
}

/// A shadow behind a shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub blur: f32,
    pub offset: (f32, f32),
}

/// Text in a frame.
#[derive(Clone, Debug)]
pub struct TextBox {
    /// From the frame's space to the slide.
    pub matrix: Matrix,
    /// Where the text may go, insets already taken off.
    pub frame: Rect,
    pub body: TextBody,
}

/// Paragraphs with everything about them decided.
#[derive(Clone, Debug)]
pub struct TextBody {
    pub paragraphs: Vec<Paragraph>,
    pub anchor: Anchor,
    /// Center the text as a block, without changing how its lines are aligned to each other.
    pub center_block: bool,
    pub wrap: bool,
    /// Columns and the gap between them.
    pub columns: (u32, f32),
    pub shrink: Shrink,
}

/// Whether text is drawn smaller if it does not fit its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shrink {
    No,
    /// PowerPoint already made it fit and stored by how much, which the sizes include. With the same fonts nothing is
    /// left to do, even if a line sticks out: that is how PowerPoint shows it.
    Stored,
    /// The text should fit, but no program has worked out how small that is.
    Wanted,
}

impl TextBody {
    /// The same text at another size.
    pub fn scaled(&self, by: f32) -> TextBody {
        let mut body = self.clone();
        for paragraph in &mut body.paragraphs {
            let styles = paragraph.runs.iter_mut().map(|run| &mut run.style);
            for style in styles.chain([&mut paragraph.end]) {
                style.size *= by;
                style.spacing *= by;
            }
            for spacing in [
                &mut paragraph.before,
                &mut paragraph.after,
                &mut paragraph.line,
            ] {
                if let Spacing::Points(points) = spacing {
                    *points *= by;
                }
            }
            if let Some(bullet) = &mut paragraph.bullet {
                bullet.size *= by;
            }
        }
        body
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Debug)]
pub struct Paragraph {
    pub runs: Vec<Run>,
    /// The size and font of an empty line.
    pub end: CharStyle,
    pub align: Align,
    pub rtl: bool,
    /// Distance from the leading edge: the left one, or the right one for right-to-left text.
    pub margin: f32,
    /// How much further in the first line starts. Usually negative: the bullet hangs there.
    pub indent: f32,
    pub margin_end: f32,
    pub before: Spacing,
    pub after: Spacing,
    pub line: Spacing,
    pub bullet: Option<Bullet>,
    /// Distance between default tab stops.
    pub tab: f32,
    /// Tab stops from the leading edge.
    pub tabs: Vec<(f32, TabKind)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Start,
    Center,
    End,
}

/// Physical sides: left stays left in right-to-left text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spacing {
    /// A multiple of the line's height.
    Lines(f32),
    Points(f32),
}

/// Text in one style. A line break is the character U+2028 in `text`.
#[derive(Clone, Debug)]
pub struct Run {
    pub text: String,
    pub style: CharStyle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CharStyle {
    /// Fonts for Latin, East Asian and right-to-left or complex scripts, and for symbols if the run sets one.
    pub latin: Arc<str>,
    pub east_asian: Arc<str>,
    pub complex: Arc<str>,
    pub symbol: Option<Arc<str>>,
    /// Points, after autofit.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// How far above the line, as a fraction of the size. Not 0: the text is also drawn smaller.
    pub raise: f32,
    /// Extra space between letters.
    pub spacing: f32,
    /// `None`: the text is there but invisible.
    pub color: Option<Color>,
    /// Takes the place of the colour.
    pub gradient: Option<Arc<Gradient>>,
    pub highlight: Option<Color>,
}

#[derive(Clone, Debug)]
pub struct Bullet {
    pub mark: Mark,
    pub color: Option<Color>,
    /// Points.
    pub size: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    /// Characters and their font.
    Text(String, Arc<str>),
    Picture(Arc<str>),
}

/// Tells how large text will be. Tables grow with their text and charts make room for their labels, so building a
/// scene needs this; on Windows it is DirectWrite, in tests an estimate.
pub trait Measure {
    /// Width and height of a body wrapped at `width`, or not wrapped if the body says so.
    fn measure(&self, body: &TextBody, width: f32) -> (f32, f32);
}

/// Takes every character for half as wide as it is high.
pub struct Estimate;

impl Measure for Estimate {
    fn measure(&self, body: &TextBody, width: f32) -> (f32, f32) {
        let mut size = (0.0f32, 0.0f32);
        for paragraph in &body.paragraphs {
            let mut line = paragraph.margin + paragraph.indent.max(0.0);
            let mut widest = line;
            let mut lines = 1.0;
            let mut height = paragraph.end.size;
            for run in &paragraph.runs {
                height = height.max(run.style.size);
                for c in run.text.chars() {
                    line += run.style.size * 0.5;
                    if c == '\u{2028}' || (body.wrap && line > width) {
                        lines += 1.0;
                        line = paragraph.margin;
                    }
                    widest = widest.max(line);
                }
            }
            size.0 = size.0.max(widest);
            size.1 += lines * height * 1.2;
        }
        size
    }
}
