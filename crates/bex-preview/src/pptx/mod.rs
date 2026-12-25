//! Slides: PPTX decks, drawn by Bex itself.
//!
//! [`PptxProvider`] answers with a [`PagedDoc`] as soon as the zip directory and the slide list have been read. A
//! slide is then read when it is asked for, together with the layout, master and theme it inherits from, so the first
//! slide of a deck costs the same whether the deck has 3 slides or 300.
//!
//! | Step | Modules |
//! | --- | --- |
//! | The file: zip parts, their XML, the links between them | `package`, `xml`, `deck` |
//! | What a slide looks like, with everything inherited decided: a `Scene` | `slide`, `text`, `table`, `chart` |
//! | The vocabulary they share: colours, fills, outlines, fonts, list numbers | `color`, `paint`, `geometry`, `theme`, `numbers`, `scene` |
//! | Its pictures: which it needs, decoded at the same time, and kept | `gather`, `shelf` |
//! | The first slide, drawn before the deck is shown | `first` |
//! | Pixels, with Direct2D and DirectWrite in software | `win` |
//!
//! Everything but the last step runs and is tested on any system. Where Direct2D does not exist, slides are drawn as
//! a plain sheet in their background colour.
//!
//! # What is not drawn
//!
//! Radar, surface, stock and bubble charts, SmartArt without the drawing PowerPoint stores beside it,
//! embedded objects without a picture, and pictures no codec here can read. Each becomes a thin box with the object's
//! name, and [`PagedDoc::simplified`] says so.
//!
//! Left out silently, because the slide reads the same without them: animations, transitions, 3-D effects, glows,
//! soft edges, inner shadows and reflections. Drawn plainer than they are: 3-D charts as flat ones, double lines
//! around shapes as one line, rectangular gradients as oval ones, and letters stacked on top of each other as text that
//! is turned.

// Where there is no Direct2D, the details of a scene are worked out and tested but not drawn.
#![cfg_attr(not(windows), allow(dead_code))]

mod chart;
mod color;
mod deck;
mod first;
mod gather;
mod geometry;
mod numbers;
mod package;
mod paint;
mod scene;
mod shelf;
mod slide;
mod table;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod xml;

#[cfg(not(windows))]
#[path = "plain.rs"]
mod painter;
#[cfg(windows)]
#[path = "win/mod.rs"]
mod painter;

use std::sync::{Arc, Mutex, PoisonError};

use crate::{
    api::{
        Bitmap, ByteSource, Cancel, Content, Cost, Fail, FileKind, PagedDoc, Provider, Reach,
        Request, Tier,
    },
    model::{CardReason, InfoCard},
};
use deck::Deck;
use package::Package;
use painter::Painter;
use scene::{Estimate, Scene};

/// Decks above this size, and all that are not on a local disk, offer their thumbnail before the first slide.
const LARGE: u64 = 20 << 20;
/// No slide is drawn larger than this on either side. Four times a 4K screen's width in pixels to fill.
const MAX_SIDE: f32 = 8192.0;

/// Draws PowerPoint decks: PPTX, PPSX, POTX, PPTM.
pub struct PptxProvider;

impl Provider for PptxProvider {
    fn name(&self) -> &'static str {
        "pptx"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Pptx
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        let reach = req.source.reach();
        match tier {
            // The first slide of a local deck is there nearly as soon as the thumbnail would be, and sharper.
            Tier::Quick => match reach {
                Reach::CloudPlaceholder => None,
                Reach::Local if req.source.len() <= LARGE => None,
                Reach::Local => Some(Cost::Fast),
                Reach::Share | Reach::Remote => Some(Cost::Slow),
            },
            Tier::Full => Some(match reach {
                Reach::Local | Reach::Share => Cost::Slow,
                Reach::Remote | Reach::CloudPlaceholder => Cost::Heavy,
            }),
        }
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let (source, cancel) = (&req.source, &req.cancel);
        if tier == Tier::Quick {
            if source.reach() == Reach::CloudPlaceholder {
                return Err(Fail::Blocked("placeholder"));
            }
            let package = Package::open(source.clone(), cancel)?;
            let picture = thumbnail(&package, req.key.px, cancel)?.ok_or(Fail::Unsupported)?;
            emit(Content::Image(picture));
            return Ok(());
        }
        match SlideDeck::open(source.clone(), cancel) {
            Ok(deck) => {
                let deck = Arc::new(deck);
                first::draw(&deck, req.key.px, cancel);
                emit(Content::Pages(deck));
                Ok(())
            }
            Err(Fail::Damaged) => {
                let head = source.read_up_to(0, 512, cancel)?;
                if head.starts_with(&OLE_MAGIC) {
                    return if is_encrypted(&**source, &head, cancel)? {
                        emit(Content::Card(InfoCard {
                            kind: Some("PowerPoint Presentation".into()),
                            // Without `CardAction::EnterPassword`: Bex cannot decrypt Office files, so asking for the
                            // password would lead nowhere.
                            reason: Some(CardReason::NeedsPassword(false)),
                            ..InfoCard::default()
                        }));
                        Ok(())
                    } else {
                        Err(Fail::Unsupported)
                    };
                }
                // The slides are beyond reading, but the picture of the first one may not be.
                let picture = Package::open(source.clone(), cancel)
                    .and_then(|package| thumbnail(&package, req.key.px, cancel))?
                    .ok_or(Fail::Damaged)?;
                emit(Content::Image(picture));
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// An open deck.
pub struct SlideDeck {
    first: first::First,
    deck: Deck,
    painter: Painter,
    /// What has been learned about each slide by reading it.
    known: Mutex<Vec<Known>>,
}

#[derive(Clone, Default)]
struct Known {
    title: Option<Arc<str>>,
    simplified: bool,
}

impl SlideDeck {
    /// Opens a deck: reads its zip directory and its list of slides, no slide yet. Blocks.
    pub fn open(source: Arc<dyn ByteSource>, cancel: &Cancel) -> Result<SlideDeck, Fail> {
        let painter = Painter::new(is_from_here(&*source))?;
        let deck = Deck::open(source, cancel)?;
        let known = Mutex::new(vec![Known::default(); deck.slide_count()]);
        Ok(SlideDeck {
            first: first::First::default(),
            deck,
            painter,
            known,
        })
    }

    /// Whether a slide is marked as hidden, which PowerPoint skips in a show. Blocks: it reads the slide.
    pub fn is_hidden(&self, page: usize, cancel: &Cancel) -> Result<bool, Fail> {
        let sheets = self.deck.sheets(page, cancel)?;
        Ok(sheets.slide.doc.root().flag("show") == Some(false))
    }

    fn learn(&self, page: usize, scene: &Scene) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = known.get_mut(page) {
            known.title.clone_from(&scene.title);
            known.simplified |= scene.simplified;
        }
    }

    fn known(&self, page: usize) -> Option<Known> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.get(page).cloned()
    }

    fn draw(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Bitmap, Fail> {
        let mut scene = slide::scene(&self.deck, page, &self.painter, cancel)?;
        let size = fit(self.deck.size, px);
        if page == 0 && !gather::takes_long(&scene, &self.deck.package, size) {
            self.first.is_quick();
        }
        let bitmap = self
            .painter
            .paint(&mut scene, &self.deck.package, size, cancel)?;
        self.learn(page, &scene);
        Ok(bitmap)
    }

    fn draw_or_stand_in(
        &self,
        page: usize,
        px: (u16, u16),
        cancel: &Cancel,
    ) -> Result<Bitmap, Fail> {
        match self.draw(page, px, cancel) {
            // The first slide has a stand-in: the picture PowerPoint saved with the deck.
            Err(Fail::Damaged) if page == 0 => match thumbnail(&self.deck.package, px, cancel)? {
                Some(picture) => {
                    if let Some(known) = self
                        .known
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .first_mut()
                    {
                        known.simplified = true;
                    }
                    Ok(picture)
                }
                None => Err(Fail::Damaged),
            },
            result => result,
        }
    }
}

impl PagedDoc for SlideDeck {
    fn page_count(&self) -> usize {
        self.deck.slide_count()
    }

    fn page_size(&self, _page: usize) -> (f32, f32) {
        self.deck.size
    }

    fn render(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Bitmap, Fail> {
        if page != 0 {
            return self.draw_or_stand_in(page, px, cancel);
        }
        let size = fit(self.deck.size, px);
        if let Some(slide) = self.first.take(px, size, cancel)? {
            return Ok(slide);
        }
        let slide = self.draw_or_stand_in(0, px, cancel)?;
        self.first.drawn_for(px, size);
        Ok(slide)
    }

    fn text(&self, page: usize, cancel: &Cancel) -> Result<String, Fail> {
        // Sizes do not matter here, so this needs no fonts.
        let scene = slide::scene(&self.deck, page, &Estimate, cancel)?;
        self.learn(page, &scene);
        Ok(scene.text)
    }

    fn label(&self, page: usize) -> Option<Arc<str>> {
        self.known(page)?.title
    }

    fn simplified(&self, page: usize) -> bool {
        self.known(page).is_some_and(|known| known.simplified)
    }

    fn byte_len(&self) -> usize {
        self.deck.byte_len() + self.painter.byte_len() + self.first.byte_len()
    }
}

/// The largest size in pixels with a slide's proportions that fits into a box.
fn fit((w, h): (f32, f32), px: (u16, u16)) -> (u32, u32) {
    let (box_w, box_h) = (f32::from(px.0).min(MAX_SIDE), f32::from(px.1).min(MAX_SIDE));
    let scale = (box_w / w).min(box_h / h);
    let side = |points: f32| (points * scale).round().max(1.0) as u32;
    (side(w), side(h))
}

/// The picture of the first slide that PowerPoint saves with a deck, no larger than it is. `None` also if there is
/// one that shows something else.
fn thumbnail(package: &Package, px: (u16, u16), cancel: &Cancel) -> Result<Option<Bitmap>, Fail> {
    let Some(name) = Deck::thumbnail(package, cancel) else {
        return Ok(None);
    };
    match package.read(&name, cancel) {
        Ok(bytes) => {
            let slide = Deck::slide_size(package, cancel);
            Ok(painter::decode(&bytes, px).filter(|picture| shows_slide(picture, slide)))
        }
        Err(Fail::Cancelled) => Err(Fail::Cancelled),
        Err(_) => Ok(None),
    }
}

/// Whether a stored picture can be the deck's first slide. Programs that write decks from a template often leave the
/// template's picture in: an empty sheet, mostly, or one of other proportions.
fn shows_slide(picture: &Bitmap, slide: Option<(f32, f32)>) -> bool {
    let (w, h) = (picture.width() as f32, picture.height() as f32);
    if let Some((slide_w, slide_h)) = slide {
        // Rounding to whole pixels moves a small picture's proportions a little.
        let expected = w * slide_h / slide_w;
        if (h - expected).abs() > expected * 0.03 + 1.0 {
            return false;
        }
    }
    let pixels = picture.bytes().as_chunks::<4>().0;
    let differs = |a: &[u8; 4], b: &[u8; 4]| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 3);
    pixels.iter().any(|pixel| differs(pixel, &pixels[0]))
}

/// Whether a file is known not to have come from the internet: it is on a disk of this computer, and Windows has not
/// marked it. Anything that cannot be told counts as from the internet.
fn is_from_here(source: &dyn ByteSource) -> bool {
    let Some(path) = source
        .local_path()
        .filter(|_| source.reach() == Reach::Local)
    else {
        return false;
    };
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    let text = match std::fs::read(mark) {
        Ok(text) => text,
        Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
    };
    // 0 is this computer, 1 the local network, 2 trusted sites, 3 the internet.
    let text = String::from_utf8_lossy(&text);
    text.lines()
        .find_map(|line| line.trim().strip_prefix("ZoneId="))
        .and_then(|zone| zone.trim().parse::<u8>().ok())
        .is_some_and(|zone| zone < 3)
}

/// How the container of old and of encrypted Office files begins.
const OLE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Whether an OLE container holds an encrypted Office file rather than an old binary one: whether the first names in
/// its directory include `EncryptedPackage`.
fn is_encrypted(source: &dyn ByteSource, head: &[u8], cancel: &Cancel) -> Result<bool, Fail> {
    let (Some(shift), Some(sector)) = (
        head.get(30..).and_then(|rest| rest.first_chunk()),
        head.get(48..).and_then(|rest| rest.first_chunk()),
    ) else {
        return Ok(false);
    };
    let shift = u16::from_le_bytes(*shift).clamp(7, 16);
    let at = (u64::from(u32::from_le_bytes(*sector)) + 1) << shift;
    let directory = source.read_up_to(at, 4096, cancel)?;
    let name: Vec<u8> = "EncryptedPackage"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    Ok(directory.windows(name.len()).any(|part| part == name))
}
