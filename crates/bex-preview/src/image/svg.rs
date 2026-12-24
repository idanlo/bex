//! SVG, drawn at the size it is shown at.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};

use parking_lot::Mutex;
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{self, FontData, FontFamily, FontKey, FontResolver, FontStyle},
};

use crate::{
    api::{Bitmap, Content, Cost, Fact, Fail, FileKind, Identity, Provider, Reach, Request, Tier},
    fonts::{self, Face},
};

/// SVG files. Drawn as large as the box allows, on a transparent background.
///
/// Nothing outside the file is loaded, whatever it asks for: pictures only from `data:` addresses, no style sheets, no
/// scripts. Fonts are the ones installed.
#[derive(Default)]
pub struct Vectors {
    /// How large the last few say they are. The facts are asked for after the drawing, and finding out means reading all
    /// of it again.
    sizes: Mutex<VecDeque<(Identity, (f32, f32))>>,
}

/// More are drawn at the same time by the sessions of a few windows only.
const REMEMBERED: usize = 8;

impl Vectors {
    fn size(&self, req: &Request) -> Result<(f32, f32), Fail> {
        let id = &req.key.id;
        let known = self.sizes.lock().iter().find(|(i, _)| i == id).map(|k| k.1);
        match known {
            Some(size) => Ok(size),
            None => parse(req).map(|tree| (tree.size().width(), tree.size().height())),
        }
    }

    fn remember(&self, id: &Identity, size: (f32, f32)) {
        let mut sizes = self.sizes.lock();
        sizes.retain(|(known, _)| known != id);
        sizes.push_back((id.clone(), size));
        if sizes.len() > REMEMBERED {
            sizes.pop_front();
        }
    }
}

/// Drawings larger than this are mostly map data that takes minutes.
const LARGEST: u64 = 4 << 20;

fn parse(req: &Request) -> Result<usvg::Tree, Fail> {
    let len = req.source.len();
    if len > LARGEST {
        return Err(Fail::TooLarge(len));
    }
    let bytes = req.source.read_up_to(0, LARGEST as usize, &req.cancel)?;
    let options = usvg::Options {
        font_family: fonts::DEFAULT.into(),
        max_depth: 256,
        ..usvg::Options::default()
    };
    let fonts = Fonts::default();
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _, _| None),
        },
        font: &fonts,
    };
    usvg::Tree::from_data(&bytes, &options, &resolvers).map_err(|e| {
        log::debug!("{}: {e}", req.name);
        Fail::Damaged
    })
}

impl Provider for Vectors {
    fn name(&self) -> &'static str {
        "svg"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Svg
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        (tier == Tier::Full).then(|| {
            if req.source.len() < 200 << 10 && req.source.reach() == Reach::Local {
                Cost::Fast
            } else {
                Cost::Slow
            }
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let tree = parse(req)?;
        req.cancel.check()?;
        let size = tree.size();
        self.remember(&req.key.id, (size.width(), size.height()));
        let (box_w, box_h) = (
            f32::from(req.key.px.0.max(1)),
            f32::from(req.key.px.1.max(1)),
        );
        let scale = (box_w / size.width()).min(box_h / size.height());
        let side = |s: f32, most: f32| (s * scale).round().clamp(1.0, most) as u32;
        let (w, h) = (side(size.width(), box_w), side(size.height(), box_h));
        let mut canvas = Pixmap::new(w, h).ok_or(Fail::Damaged)?;
        resvg::render(
            &tree,
            Transform::from_scale(w as f32 / size.width(), h as f32 / size.height()),
            &mut canvas.as_mut(),
        );
        let bitmap = Bitmap::from_rgba(w, h, canvas.take_demultiplied()).ok_or(Fail::Damaged)?;
        emit(Content::Image(bitmap));
        Ok(())
    }

    fn facts(&self, req: &Request) -> Result<Vec<Fact>, Fail> {
        let (width, height) = self.size(req)?;
        let size = format!("{} × {}", width.round(), height.round());
        Ok(vec![("Dimensions".into(), size.into())])
    }
}

/// Finds installed fonts for text in a drawing, and only when there is text.
#[derive(Default)]
struct Fonts {
    /// The faces handed out; a key is the position here.
    used: Mutex<Vec<Face>>,
    /// The files that were read for this drawing. Those for Chinese and Japanese have 10 to 20 MB, and are looked into
    /// for every letter that the wanted font doesn't have.
    files: Mutex<HashMap<PathBuf, Arc<Vec<u8>>>>,
}

impl Fonts {
    fn key(&self, face: Face) -> FontKey {
        let mut used = self.used.lock();
        let at = used.iter().position(|f| *f == face).unwrap_or_else(|| {
            used.push(face);
            used.len() - 1
        });
        FontKey(at as u64)
    }

    fn read(&self, face: &Face) -> Option<Arc<Vec<u8>>> {
        let mut files = self.files.lock();
        if let Some(known) = files.get(&face.file) {
            return Some(known.clone());
        }
        let bytes = Arc::new(std::fs::read(&face.file).ok()?);
        files.insert(face.file.clone(), bytes.clone());
        Some(bytes)
    }
}

impl FontResolver for Fonts {
    fn select_font(&self, font: &usvg::Font) -> Option<FontKey> {
        let bold = font.weight() >= 600;
        let italic = font.style() != FontStyle::Normal;
        let named = font.families().iter().find_map(|family| {
            let name = match family {
                FontFamily::Named(name) => name.as_str(),
                FontFamily::Serif | FontFamily::Fantasy | FontFamily::Cursive => fonts::SERIF,
                FontFamily::SansSerif => fonts::DEFAULT,
                FontFamily::Monospace => fonts::MONOSPACE,
            };
            fonts::find(name, bold, italic)
        });
        let face = named.or_else(|| fonts::find(fonts::DEFAULT, bold, italic))?;
        Some(self.key(face))
    }

    fn select_fallback(&self, c: char, _: &usvg::Font, used: &[FontKey]) -> Option<FontKey> {
        let key = self.key(fonts::find_for(c, |face| self.read(face))?);
        (!used.contains(&key)).then_some(key)
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        let face = self.used.lock().get(key.0 as usize)?.clone();
        Some(FontData {
            data: self.read(&face)?,
            index: face.index,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::request;

    fn draw(svg: &str, px: (u16, u16)) -> Result<Bitmap, Fail> {
        let mut got = None;
        let req = request(svg.as_bytes().to_vec(), "a.svg", px);
        let vectors = Vectors::default();
        vectors.load(Tier::Full, &req, &mut |content| got = Some(content))?;
        match got {
            Some(Content::Image(bitmap)) => Ok(bitmap),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn fills_the_box() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <rect width="10" height="10" fill="#ff8000"/></svg>"##;
        let bitmap = draw(svg, (200, 200)).unwrap();
        assert_eq!((bitmap.width(), bitmap.height()), (200, 100));
        assert_eq!(bitmap.bytes()[..4], [0, 0x80, 0xFF, 0xFF]);
        assert_eq!(bitmap.bytes()[199 * 4..][..4], [0; 4]);
    }

    #[test]
    fn the_size_is_known_after_drawing() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"/>"##;
        let vectors = Vectors::default();
        let req = request(svg.as_bytes().to_vec(), "a.svg", (100, 100));
        let size = |vectors: &Vectors, req: &Request| vectors.facts(req).unwrap()[0].1.to_string();
        assert_eq!(size(&vectors, &req), "20 × 10"); // also without
        vectors.load(Tier::Full, &req, &mut |_| {}).unwrap();
        assert_eq!(vectors.sizes.lock().len(), 1);
        assert_eq!(size(&vectors, &req), "20 × 10");
        for i in 0..20 {
            let id = Identity {
                len: i,
                ..req.key.id.clone()
            };
            vectors.remember(&id, (1.0, 1.0));
        }
        assert_eq!(vectors.sizes.lock().len(), REMEMBERED);
    }

    #[test]
    fn asks_for_nothing_outside() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("red.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([255, 0, 0]))
            .save(&secret)
            .unwrap();
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">
            <image width="10" height="10" xlink:href="{}"/></svg>"##,
            secret.display()
        );
        let bitmap = draw(&svg, (10, 10)).unwrap();
        assert!(bitmap.bytes().iter().all(|&b| b == 0));
    }

    #[test]
    fn broken_and_endless() {
        assert!(matches!(draw("<svg", (10, 10)), Err(Fail::Damaged)));
        assert!(matches!(draw("not xml", (10, 10)), Err(Fail::Damaged)));
        // Entities that grow without end.
        let mut bomb = String::from("<!DOCTYPE svg [<!ENTITY a0 \"aaaaaaaaaa\">");
        for i in 1..12 {
            let last = format!("&a{};", i - 1).repeat(10);
            bomb += &format!("<!ENTITY a{i} \"{last}\">");
        }
        bomb += "]><svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><text>&a11;</text></svg>";
        let _ = draw(&bomb, (10, 10));
        let deep = "<g>".repeat(100_000);
        let _ = draw(
            &format!("<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>{deep}"),
            (10, 10),
        );
    }
}
