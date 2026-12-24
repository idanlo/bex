//! Fonts: what they are called, and what they look like.

use std::sync::Arc;

use resvg::tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Transform};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, OutlinePen},
    raw::{FileRef, TableProvider},
    string::StringId,
};

use super::Facts;
use crate::{
    api::{Bitmap, Cancel, Fail, Request},
    model::InfoCard,
};

/// The largest fonts there are, for Chinese, have 40 MB.
const MOST: u64 = 64 << 20;

const LATIN: &str = "The quick brown fox jumps over the lazy dog";
const DIGITS: &str = "ABC abc 0123456789 !?&@";
/// Contains every letter, like the English one.
const HEBREW: &str = "דג סקרן שט בים מאוכזב ולפתע מצא חברה";

/// Heights of the letters of the sample lines, as parts of the largest.
const SIZES: [f32; 4] = [0.4, 0.55, 0.75, 1.0];

pub fn card(req: &Request) -> Result<InfoCard, Fail> {
    let len = req.source.len();
    if len > MOST {
        return Err(Fail::TooLarge(len));
    }
    let bytes = req.source.read_up_to(0, MOST as usize, &req.cancel)?;
    // Web fonts are compressed, which skrifa doesn't undo: they get a card without facts.
    let file = FileRef::new(&bytes).map_err(|_| Fail::Unsupported)?;
    let count = match &file {
        FileRef::Font(_) => 1,
        FileRef::Collection(all) => all.len(),
    };
    let font = file
        .fonts()
        .next()
        .and_then(Result::ok)
        .ok_or(Fail::Damaged)?;
    let name = |id| {
        let name = font.localized_strings(id).english_or_first();
        name.map(|name| name.to_string())
    };
    let mut facts = Facts::default();
    facts.add("Font", name(StringId::FULL_NAME));
    let family = name(StringId::TYPOGRAPHIC_FAMILY_NAME).or_else(|| name(StringId::FAMILY_NAME));
    facts.add("Family", family);
    let style =
        name(StringId::TYPOGRAPHIC_SUBFAMILY_NAME).or_else(|| name(StringId::SUBFAMILY_NAME));
    facts.add("Style", style);
    let version = name(StringId::VERSION_STRING);
    let version = version
        .as_deref()
        .map(|v| v.trim_start_matches("Version ").to_owned());
    facts.add("Version", version);
    let glyphs = font.maxp().ok().map(|table| table.num_glyphs());
    facts.add("Glyphs", glyphs.map(|n| n.to_string()));
    facts.add("Fonts in this file", (count > 1).then(|| count.to_string()));
    facts.add("Copyright", name(StringId::COPYRIGHT_NOTICE));
    if facts.0.is_empty() {
        return Err(Fail::Damaged);
    }
    Ok(InfoCard {
        picture: sample(&font, req)?.map(Arc::new),
        facts: facts.0,
        ..InfoCard::default()
    })
}

/// A line of text in the font, one glyph after the other. Enough for a look at the letters.
struct Line {
    glyphs: Vec<GlyphId>,
    size: f32,
}

/// Draws a line at each size on a transparent background. `None` for fonts without outlines or letters.
fn sample(font: &FontRef, req: &Request) -> Result<Option<Bitmap>, Fail> {
    let letters = font.charmap();
    let glyphs = |text: &str| {
        let all: Vec<GlyphId> = text.chars().filter_map(|c| letters.map(c)).collect();
        (all.len() == text.chars().count()).then_some(all)
    };
    let width = f32::from(req.key.px.0).clamp(64.0, 1600.0);
    let mut lines = Vec::new();
    // As large as fits, whether the font is wide or narrow.
    let metrics = font.glyph_metrics(Size::new(1.0), LocationRef::default());
    let largest = |all: &[GlyphId]| {
        let advance = all.iter().filter_map(|g| metrics.advance_width(*g));
        (width / advance.sum::<f32>().max(1.0) * 0.98).min(width * 0.08)
    };
    let mut normal = width * 0.045;
    if let Some(all) = glyphs(LATIN) {
        let largest = largest(&all);
        normal = largest * SIZES[2];
        lines.extend(SIZES.map(|size| Line {
            glyphs: all.clone(),
            size: size * largest,
        }));
        lines.extend(glyphs(DIGITS).map(|glyphs| Line {
            glyphs,
            size: normal,
        }));
    }
    // Written from the right, which for letters that don't join is the same backwards.
    let hebrew: String = HEBREW.chars().rev().collect();
    lines.extend(glyphs(&hebrew).map(|glyphs| Line {
        glyphs,
        size: normal,
    }));
    if lines.is_empty() {
        // Symbols, or a script of its own: the first characters it has.
        let own: Vec<GlyphId> = letters.mappings().map(|(_, g)| g).take(24).collect();
        if own.is_empty() {
            return Ok(None);
        }
        lines.extend(own.chunks(8).map(|part| Line {
            glyphs: part.to_vec(),
            size: width * 0.08,
        }));
    }
    let height: f32 = lines.iter().map(|line| line.size * 1.6).sum();
    let height = height.min(f32::from(req.key.px.1.max(64)));
    let Some(mut canvas) = Pixmap::new(width as u32, height.ceil() as u32) else {
        return Ok(None);
    };
    let mut paint = Paint::default();
    let shade = if req.key.dark { 255 } else { 26 };
    paint.set_color_rgba8(shade, shade, shade, 255);
    let mut top = 0.0;
    let mut drawn = false;
    for line in &lines {
        let base = top + line.size * 1.15;
        top += line.size * 1.6;
        if top > height + 1.0 {
            break;
        }
        drawn |= draw(font, line, base, &mut canvas, &paint, &req.cancel)?;
    }
    if !drawn {
        return Ok(None);
    }
    let (width, height) = (canvas.width(), canvas.height());
    Ok(Bitmap::from_rgba(width, height, canvas.take_demultiplied()))
}

fn draw(
    font: &FontRef,
    line: &Line,
    base: f32,
    canvas: &mut Pixmap,
    paint: &Paint,
    cancel: &Cancel,
) -> Result<bool, Fail> {
    let size = Size::new(line.size);
    let metrics = font.glyph_metrics(size, LocationRef::default());
    let outlines = font.outline_glyphs();
    let mut x = 0.0;
    let mut drawn = false;
    for glyph in &line.glyphs {
        cancel.check()?;
        if x > canvas.width() as f32 {
            break;
        }
        if let Some(outline) = outlines.get(*glyph) {
            let mut pen = Pen(PathBuilder::new());
            let settings = DrawSettings::unhinted(size, LocationRef::default());
            if outline.draw(settings, &mut pen).is_ok()
                && let Some(path) = pen.finish()
            {
                let place = Transform::from_row(1.0, 0.0, 0.0, -1.0, x, base);
                canvas.fill_path(&path, paint, FillRule::Winding, place, None);
                drawn = true;
            }
        }
        x += metrics.advance_width(*glyph).unwrap_or(line.size / 2.0);
    }
    Ok(drawn)
}

struct Pen(PathBuilder);

impl Pen {
    fn finish(self) -> Option<Path> {
        self.0.finish()
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(cx, cy, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.cubic_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fonts, testing::request};

    #[test]
    fn a_font_and_pieces_of_it() {
        let Some(face) = fonts::find("arial", false, false) else {
            return; // a machine without fonts, such as a build server
        };
        let bytes = std::fs::read(face.file).unwrap();
        let found = card(&request(bytes.clone(), "arial.ttf", (600, 400))).unwrap();
        assert_eq!(found.facts[0], ("Font".into(), "Arial".into()));
        assert_eq!(found.facts[2], ("Style".into(), "Regular".into()));
        let picture = found.picture.unwrap();
        assert_eq!(picture.width(), 600);
        // Dark letters, and nothing else.
        let pixels = picture.bytes().as_chunks::<4>().0;
        assert!(pixels.iter().filter(|p| p[3] == 255).count() > 2000);
        assert!(pixels.iter().all(|p| p[3] == 0 || p[0] < 40));

        for end in [0, 3, 12, 100, 2000, bytes.len() / 2, bytes.len() - 9] {
            let _ = card(&request(&bytes[..end], "arial.ttf", (600, 400)));
        }
        for seed in 0..60usize {
            let mut bad = bytes.clone();
            for i in 0..200 {
                let at = (seed * 7919 + i * 104_729) % if i % 2 == 0 { 400 } else { bad.len() };
                bad[at] = (seed * i) as u8;
            }
            let _ = card(&request(bad, "arial.ttf", (600, 400)));
        }
    }
}
