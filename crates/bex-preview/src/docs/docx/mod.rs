//! Word documents, as one flow of blocks and not as pages: that is why they are quick and why they look plain.
//!
//! Text, headings, lists, tables, pictures, links, notes and text boxes are kept, in reading order and with their
//! direction. Page headers, columns, exact fonts and spacing are not. Changes are shown as accepted.
//!
//! The text is emitted first, with room for its pictures; they follow as they are decoded, by up to four threads that end
//! with the load.

mod numbering;
mod reader;
mod styles;

use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;

use numbering::Numbering;
use reader::{Flow, Reader, Wanted};
use styles::Styles;

pub(super) use reader::{link_of, symbol};

use super::{
    cost,
    file::{Near, settled},
    package::Package,
    parts::apart,
    picture::Picture,
};
use crate::{
    api::{
        Bitmap, ByteSource, Cancel, Content, Cost, Fail, FileKind, Provider, Reach, Request, Tier,
    },
    model::Block,
};

/// Decoded pictures of one document that are kept. The rest are named.
const PICTURES: usize = 64 << 20;
/// What the pictures that are being decoded at one moment may take together, with the files they are in. One that takes
/// more by itself is decoded alone.
const AT_ONCE: usize = 256 << 20;
/// Threads that decode. Where somebody waits for something else, only half as many.
const DECODERS: usize = 4;
/// The first pictures are shown one by one, as soon as each is there, and the others every so often.
const FIRST: usize = 2;
const OFTEN: Duration = Duration::from_millis(150);

/// A document up to this size is there in half a second whatever is in it, and so is a larger one whose packed text is no
/// larger.
const SHORT: u64 = 16 << 20;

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
        (tier == Tier::Full).then(|| cost(req, SHORT / 16))
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        settled(load(req, emit), &req.cancel)
    }
}

/// How large the text of a document is, as it is packed in the file, and what it costs to show it. Of a report with photos
/// the text is the hundredth part, and it is there before the first photo. `None` where the size of the file has the say, see
/// [`has_own_text_size`]. Reads the list of the parts from the end of the file.
pub(crate) fn text(source: &Arc<dyn ByteSource>, cancel: &Cancel) -> Option<(u64, Cost)> {
    if !has_own_text_size(&**source) {
        return None;
    }
    // What is wrong with it is found out by loading it.
    let mut package = Package::open(source.clone(), cancel).ok()?;
    let main = package.main_part("word/document.xml").ok()?;
    let len = package.packed_size(&main);
    let cost = if len <= SHORT {
        Cost::Slow
    } else {
        Cost::Heavy
    };
    Some((len, cost))
}

/// Whether [`text`] can say it: not from a server that asks for each request, and not out of an archive.
pub(crate) fn has_own_text_size(source: &dyn ByteSource) -> bool {
    matches!(source.reach(), Reach::Local | Reach::Share) && !source.keeps_what_it_reads()
}

fn load(req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
    let mut package = Package::open(Near::over(&req.source), &req.cancel)?;
    let main = package.main_part("word/document.xml")?;
    let relations = lenient(package.relations(&main), &req.cancel)?;
    let part = |kind: &str, usual: &str| {
        let named = relations.values().find(|relation| relation.kind == kind);
        named.map_or_else(|| usual.to_string(), |relation| relation.target.clone())
    };
    let styles = match lenient(package.xml(&part("styles", "word/styles.xml")), &req.cancel)? {
        Some(mut xml) => lenient(Styles::read(&mut xml), &req.cancel)?,
        None => Styles::default(),
    };
    let numbering = match lenient(
        package.xml(&part("numbering", "word/numbering.xml")),
        &req.cancel,
    )? {
        Some(mut xml) => lenient(Numbering::read(&mut xml), &req.cancel)?,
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
            Err(Fail::Damaged) if !flow.blocks.is_empty() && !req.cancel.is_cancelled() => {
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
            let relations = lenient(package.relations(&name), &req.cancel)?;
            if let Some(mut xml) = lenient(package.xml(&name), &req.cancel)? {
                lenient(
                    reader.notes(end, &mut xml, relations, &mut flow),
                    &req.cancel,
                )?;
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

/// A picture of the document, and where it is shown: a logo can be there many times.
struct Job {
    wanted: Wanted,
    /// Each block with the size and the name it has there.
    places: Vec<(usize, Wanted)>,
}

/// One that is to be decoded, or what came of it.
type Order = (usize, Picture, (u32, u32), [f32; 4]);
type Answer = (usize, Option<Bitmap>);

/// Decodes the pictures that the blocks have room for. This thread reads and unpacks, others decode.
fn pictures(
    package: &mut Package,
    req: &Request,
    blocks: &mut [Block],
    wanted: Vec<(usize, Wanted)>,
    emit: &mut dyn FnMut(Content),
) -> Result<(), Fail> {
    let mut jobs: Vec<Job> = Vec::new();
    let mut known: HashMap<(String, [u32; 4]), usize> = HashMap::new();
    for (at, wanted) in wanted {
        let key = (wanted.part.clone(), wanted.crop.map(f32::to_bits));
        let job = *known.entry(key).or_insert_with(|| {
            jobs.push(Job {
                wanted: wanted.clone(),
                places: Vec::new(),
            });
            jobs.len() - 1
        });
        jobs[job].places.push((at, wanted));
    }
    #[cfg(windows)]
    let behind = crate::win::has_low_priority();
    #[cfg(not(windows))]
    let behind = false;
    let most = if behind { DECODERS / 2 } else { DECODERS };
    let threads = thread::available_parallelism().map_or(2, |n| n.get());
    let threads = threads.min(most).min(jobs.len()).max(1);

    let width = req.key.px.0;
    let alone = Mutex::new(());
    thread::scope(|scope| {
        let (orders, take) = crossbeam_channel::unbounded::<Order>();
        let (back, answers) = crossbeam_channel::unbounded::<Answer>();
        for number in 0..threads {
            let (take, back) = (take.clone(), back.clone());
            let (alone, cancel) = (&alone, &req.cancel);
            let work = move || {
                #[cfg(windows)]
                {
                    crate::win::no_boost();
                    if behind {
                        crate::win::lower_priority();
                    }
                }
                for (job, picture, most, crop) in take {
                    let decode = || picture.decode(most, crop, alone, cancel);
                    let bitmap = catch_unwind(AssertUnwindSafe(decode));
                    let bitmap = bitmap.unwrap_or_else(|_| {
                        log::error!("a decoder panicked; the picture is left out");
                        None
                    });
                    if back.send((job, bitmap)).is_err() {
                        break;
                    }
                }
            };
            let started = thread::Builder::new()
                .name(format!("bex-pictures-{}", number + 1))
                .stack_size(4 << 20)
                .spawn_scoped(scope, work);
            // The system is out of memory or threads. One is enough, but not none.
            if let Err(e) = started {
                log::error!("can't start a thread for pictures: {e}");
                if number == 0 {
                    return Err(Fail::Io(e));
                }
                break;
            }
        }
        drop((take, back));

        // `held`: bytes of the pictures that are kept, those on their way included. `busy`: what decoding takes now.
        let (mut held, mut busy, mut left) = (0, 0, jobs.len());
        let mut on_way: HashMap<usize, (usize, usize)> = HashMap::new();
        let mut shown = Instant::now();
        let mut settle = |at: usize, bitmap: Option<Bitmap>, blocks: &mut [Block]| {
            left -= 1;
            place(&jobs[at], bitmap.map(Arc::new), blocks);
            // The last one goes with everything else.
            if left > 0 && (at < FIRST || shown.elapsed() > OFTEN) {
                emit(Content::Blocks(apart(blocks.to_vec())));
                shown = Instant::now();
            }
        };
        for (at, job) in jobs.iter().enumerate() {
            req.cancel.check()?;
            let picture = match held > PICTURES {
                true => None,
                false => {
                    lenient(package.bytes(&job.wanted.part), &req.cancel)?.and_then(Picture::look)
                }
            };
            let Some(picture) = picture else {
                settle(at, None, blocks);
                continue;
            };
            let (room, crop) = (most_pixels(job.wanted.size, width), job.wanted.crop);
            let to = picture.size(room, crop);
            let (weight, bytes) = (picture.weight(to), to.0 as usize * to.1 as usize * 4);
            // Those that are done, and as many more as it takes to have room for this one.
            loop {
                let full = busy + weight > AT_ONCE || on_way.len() >= threads * 2;
                let answer = match full && !on_way.is_empty() {
                    true => answers.recv().ok(),
                    false => answers.try_recv().ok(),
                };
                let Some((at, bitmap)) = answer else { break };
                req.cancel.check()?;
                let (weight, bytes) = on_way.remove(&at).unwrap_or_default();
                busy -= weight;
                held -= if bitmap.is_none() { bytes } else { 0 };
                settle(at, bitmap, blocks);
            }
            (held, busy) = (held + bytes, busy + weight);
            on_way.insert(at, (weight, bytes));
            _ = orders.send((at, picture, room, crop));
        }
        drop(orders);
        for (at, bitmap) in answers {
            req.cancel.check()?;
            settle(at, bitmap, blocks);
        }
        Ok(req.cancel.check()?)
    })
}

/// Puts a picture, or the note that there is none, into its places.
fn place(job: &Job, bitmap: Option<Arc<Bitmap>>, blocks: &mut [Block]) {
    for (at, wanted) in &job.places {
        let block = match &bitmap {
            Some(bitmap) => Block::Picture {
                size: match wanted.size {
                    (w, h) if w > 0.0 && h > 0.0 => (w, h),
                    _ => (bitmap.width() as f32 * 0.75, bitmap.height() as f32 * 0.75),
                },
                bitmap: bitmap.clone(),
                alt: wanted.alt.clone(),
            },
            None => Block::PictureMissing(wanted.alt.clone()),
        };
        match &mut blocks[*at] {
            Block::InItem { block: place, .. } => **place = block,
            place => *place = block,
        }
    }
}

/// The pixels that a picture of this size in points can use: up to a display at 200 %, and up to the box's width.
fn most_pixels(size: (f32, f32), width: u16) -> (u32, u32) {
    let pixels = |points: f32| match points {
        points if points > 0.0 => (points * 8.0 / 3.0).ceil() as u32,
        _ => u32::MAX,
    };
    (pixels(size.0).min(width.into()), pixels(size.1).min(16_384))
}

/// Parts beside the text make it prettier. The document is shown without those that are damaged. One that was not read to its
/// end, because nobody wants the document any more, is not damaged.
fn lenient<T: Default>(result: Result<T, Fail>, cancel: &Cancel) -> Result<T, Fail> {
    match result {
        Err(_) if cancel.is_cancelled() => Err(Fail::Cancelled),
        Err(Fail::Damaged | Fail::Blocked(_)) => {
            log::info!("docx: a part of the document is damaged");
            Ok(T::default())
        }
        other => other,
    }
}

#[cfg(test)]
pub(super) mod tests;
