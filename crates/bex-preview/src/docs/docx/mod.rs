//! Word documents, as one flow of blocks and not as pages: that is why they are quick and why they look plain.
//!
//! Text, headings, lists, tables, pictures, links, notes and text boxes are kept, in reading order and with their
//! direction. Page headers, columns, exact fonts and spacing are not. Changes are shown as accepted.
//!
//! The text is emitted first, with room for its pictures; they follow as they are decoded.

mod numbering;
mod reader;
mod styles;

use std::{collections::HashMap, sync::Arc, time::Instant};

use numbering::Numbering;
use reader::{Flow, Reader, Wanted};
use styles::Styles;

pub(super) use reader::{link_of, symbol};

use super::{cost, file::settled, package::Package, parts::apart, picture};
use crate::{
    api::{Bitmap, Content, Cost, Fail, FileKind, Provider, Request, Tier},
    model::Block,
};

/// Decoded pictures of one document that are kept. The rest are named.
const PICTURES: usize = 64 << 20;

/// Shows Word documents.
pub struct DocxProvider;

impl Provider for DocxProvider {
    fn name(&self) -> &'static str {
        "docx"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Docx
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        (tier == Tier::Full).then(|| cost(req, 1 << 20))
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        settled(load(req, emit), &req.cancel)
    }
}

fn load(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    let mut package = Package::open(req.source.clone(), &req.cancel)?;
    let main = package.main_part("word/document.xml")?;
    let relations = lenient(package.relations(&main))?;
    let part = |kind: &str, usual: &str| {
        let named = relations.values().find(|relation| relation.kind == kind);
        named.map_or_else(|| usual.to_string(), |relation| relation.target.clone())
    };
    let styles = match lenient(package.xml(&part("styles", "word/styles.xml")))? {
        Some(mut xml) => lenient(Styles::read(&mut xml))?,
        None => Styles::default(),
    };
    let numbering = match lenient(package.xml(&part("numbering", "word/numbering.xml")))? {
        Some(mut xml) => lenient(Numbering::read(&mut xml))?,
        None => Numbering::default(),
    };
    let notes = [
        (false, part("footnotes", "word/footnotes.xml")),
        (true, part("endnotes", "word/endnotes.xml")),
    ];

    let mut reader = Reader::new(relations, styles, numbering);
    let mut flow = Flow::default();
    {
        let mut xml = package.main_xml(&main)?.ok_or(Fail::Damaged)?;
        let read = reader.document(&mut xml, &mut flow, &mut |blocks| {
            emit(Content::Blocks(apart(blocks.to_vec())));
        });
        match read {
            Ok(()) => {}
            // What stands before the damage is better than nothing.
            Err(Fail::Damaged) if !flow.blocks.is_empty() => {
                log::info!(
                    "docx: the document is damaged after {} blocks",
                    flow.blocks.len()
                );
            }
            Err(fail) => return Err(fail),
        }
    }
    for (end, name) in notes {
        if reader.has_notes(end) {
            let relations = lenient(package.relations(&name))?;
            if let Some(mut xml) = lenient(package.xml(&name))? {
                lenient(reader.notes(end, &mut xml, relations, &mut flow))?;
            }
        }
    }
    let Flow { mut blocks, wanted } = flow;
    if !wanted.is_empty() {
        emit(Content::Blocks(apart(blocks.clone())));
        pictures(&mut package, req, &mut blocks, wanted, emit)?;
    }
    emit(Content::Blocks(apart(blocks)));
    Ok(())
}

/// Decodes the pictures that the blocks have room for.
fn pictures(
    package: &mut Package,
    req: &Request,
    blocks: &mut [Block],
    wanted: Vec<(usize, Wanted)>,
    emit: &mut dyn FnMut(Content),
) -> Result<(), Fail> {
    let mut done: HashMap<(String, [u32; 4]), Option<Arc<Bitmap>>> = HashMap::new();
    let (mut held, mut shown) = (0, Instant::now());
    for (at, wanted) in wanted {
        req.cancel.check()?;
        let key = (wanted.part.clone(), wanted.crop.map(f32::to_bits));
        let bitmap = match done.get(&key) {
            Some(bitmap) => bitmap.clone(),
            None if held > PICTURES => None,
            None => {
                let bytes = lenient(package.bytes(&wanted.part))?;
                let bitmap = bytes.and_then(|bytes| {
                    picture::decode(&bytes, most(wanted.size, req.key.px.0), wanted.crop)
                });
                let bitmap = bitmap.map(Arc::new);
                held += bitmap.as_ref().map_or(0, |bitmap| bitmap.byte_len());
                done.insert(key, bitmap.clone());
                bitmap
            }
        };
        let block = match bitmap {
            Some(bitmap) => {
                let size = match wanted.size {
                    (w, h) if w > 0.0 && h > 0.0 => (w, h),
                    _ => (bitmap.width() as f32 * 0.75, bitmap.height() as f32 * 0.75),
                };
                Block::Picture {
                    bitmap,
                    size,
                    alt: wanted.alt,
                }
            }
            None => Block::PictureMissing(wanted.alt),
        };
        match &mut blocks[at] {
            Block::InItem { block: place, .. } => **place = block,
            place => *place = block,
        }
        if shown.elapsed().as_millis() > 150 {
            emit(Content::Blocks(apart(blocks.to_vec())));
            shown = Instant::now();
        }
    }
    Ok(())
}

/// The pixels that a picture of this size in points can use: up to a display at 200 %, and up to the box's width.
fn most(size: (f32, f32), width: u16) -> (u32, u32) {
    let pixels = |points: f32| match points {
        points if points > 0.0 => (points * 8.0 / 3.0).ceil() as u32,
        _ => u32::MAX,
    };
    (pixels(size.0).min(width.into()), pixels(size.1).min(16_384))
}

/// Parts beside the text make it prettier. The document is shown without those that are damaged.
fn lenient<T: Default>(result: Result<T, Fail>) -> Result<T, Fail> {
    match result {
        Err(Fail::Damaged | Fail::Blocked(_)) => {
            log::info!("docx: a part of the document is damaged");
            Ok(T::default())
        }
        other => other,
    }
}

#[cfg(test)]
mod tests;
