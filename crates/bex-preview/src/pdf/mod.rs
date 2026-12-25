//! PDF: hayro draws it, and `Windows.Data.Pdf` stands by for what hayro can't do.
//!
//! | Module | Holds |
//! | --- | --- |
//! | `render` | The open document on its own thread: pages, parts of pages, text |
//! | `fonts` | Fonts that a PDF names but doesn't carry, found among the ones Windows has |
//! | `text` | A page's text in reading order, Hebrew and Arabic included |
//! | `win` | `Windows.Data.Pdf`, and font lookup through DirectWrite |
//!
//! hayro is asked first because its slowest first page took 16 ms where the system's took 48 to 1,587
//! (docs/research/preview.md, section 4). The system's renderer is started only for a page hayro got wrong, a file
//! hayro can't read, and files that would take long to read whole or don't fit in memory. It runs in a process of its own,
//! because nothing else can stop or limit it (`helper.rs`).
//!
//! hayro is a patched copy, with limits on memory and a way to stop it: `third_party/hayro.md`.

mod fonts;
#[cfg(windows)]
mod helper;
mod render;
mod text;
#[cfg(windows)]
mod win;

pub(crate) use text::is_rtl;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

use hayro::hayro_syntax::{DecryptionError, LoadPdfError};
use parking_lot::Mutex;

use crate::api::{
    Bitmap, ByteSource, Cancel, Content, Cost, Fail, FileKind, PagedDoc, Part, Provider, Reach,
    Request, Tier, fit,
};

/// hayro wants the whole file in memory, so larger ones go to the system, which reads what it needs.
const IN_MEMORY: u64 = 128 << 20;
/// The same for files on a share, where reading 128 MB takes seconds before the first page shows.
const IN_MEMORY_SHARE: u64 = 16 << 20;
/// Up to here a file on a share that the system can't open is still read whole without asking. Of a larger one a person
/// is asked first: it may well be damaged, and then seconds of reading end in a card.
const SECOND_LOOK_SHARE: u64 = 64 << 20;
/// The same for files that would have to be downloaded whole.
const IN_MEMORY_REMOTE: u64 = 8 << 20;

/// Shows PDF files page by page.
pub struct PdfProvider;

impl Provider for PdfProvider {
    fn name(&self) -> &'static str {
        "pdf"
    }

    fn handles(&self, kind: FileKind) -> bool {
        kind == FileKind::Pdf
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        if tier == Tier::Quick {
            return None;
        }
        Some(match (req.source.reach(), req.source.len()) {
            (Reach::Local, 0..=0x200_0000) => Cost::Fast,
            (Reach::Local, _) | (Reach::Share, 0..=0x40_0000) => Cost::Slow,
            _ => Cost::Heavy,
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        let doc = PdfDoc::open(req.source.clone(), req.password.as_deref(), &req.cancel)?;
        emit(Content::Pages(Arc::new(doc)));
        Ok(())
    }
}

/// An open PDF.
pub struct PdfDoc {
    /// In points, turned as the page says.
    sizes: Box<[(f32, f32)]>,
    engine: Engine,
}

enum Engine {
    Hayro {
        doc: render::Document,
        bytes: Arc<Vec<u8>>,
        password: Option<Arc<str>>,
        /// The same file in the system's renderer, opened when the first page needs it.
        system: Mutex<Option<Arc<System>>>,
    },
    System(Arc<System>, Text),
}

/// The text of a file that the system draws: it doesn't give it out, so hayro opens the file when somebody asks.
struct Text {
    source: Arc<dyn ByteSource>,
    password: Option<Arc<str>>,
    doc: Mutex<Option<Arc<render::Document>>>,
    /// Bytes of the file in memory, not counting what the source keeps that the document was opened from.
    held: AtomicUsize,
}

impl Text {
    fn page(&self, page: usize, cancel: &Cancel) -> Result<String, Fail> {
        let most = match self.source.reach() {
            // Whoever asks for text has seen the page, so waiting for the file is worth it here.
            Reach::Share => IN_MEMORY,
            reach => most_in_memory(reach),
        };
        if self.source.len() > most {
            return Err(Fail::Unsupported);
        }
        let mut doc = self.doc.lock();
        let doc = match &*doc {
            Some(doc) => doc.clone(),
            None => {
                let bytes = Arc::new(read_whole(&*self.source, cancel)?);
                let opened = render::Document::open(bytes, self.password.as_deref());
                let opened = opened.map_err(|_| Fail::Unsupported)?;
                self.held.fetch_add(self.source.len() as usize, Relaxed);
                doc.insert(Arc::new(opened)).clone()
            }
        };
        doc.text(page, cancel)
    }
}

#[cfg(windows)]
pub use helper::serve_if_asked;

/// There is nothing to serve elsewhere.
#[cfg(not(windows))]
pub fn serve_if_asked() {}

#[cfg(windows)]
use helper::System;
/// There is no other renderer elsewhere.
#[cfg(not(windows))]
enum System {}

#[cfg(not(windows))]
impl System {
    fn open(_: Arc<dyn ByteSource>, _: Option<&str>, _: &Cancel) -> Result<Self, Fail> {
        Err(Fail::Unsupported)
    }

    fn sizes(&self) -> Box<[(f32, f32)]> {
        match *self {}
    }

    fn render(&self, _: usize, _: Part, _: &Cancel) -> Result<Bitmap, Fail> {
        match *self {}
    }
}

impl PdfDoc {
    /// Opens a PDF and learns the size of every page, without drawing one. Blocks.
    ///
    /// [`Fail::Encrypted`] when it needs a password or the one given is wrong.
    pub fn open(
        source: Arc<dyn ByteSource>,
        password: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Self, Fail> {
        let len = source.len();
        let whole = most_in_memory(source.reach());
        // The system reads such a file twice from end to end before it refuses it, so on a share it isn't asked.
        let cut = len > whole && source.reach() == Reach::Share && !has_end(&*source, cancel)?;
        if cut {
            log::info!("pdf: the end of this file is missing");
            if len > SECOND_LOOK_SHARE {
                return Err(Fail::TooLarge(len));
            }
        } else if len > whole {
            match Self::open_with_system(source.clone(), password, cancel) {
                // The system can't open every file, and what it says about those isn't always right. On a share it may
                // still be worth reading the file.
                Err(fail) if source.reach() == Reach::Share && len <= IN_MEMORY => {
                    log::info!("pdf: the system can't open this file: {fail}");
                    second_look(fail, len, || {
                        Ok(source.read_exact_at(0, &mut [0], cancel)?)
                    })?;
                }
                Err(Fail::Unsupported) => return Err(Fail::TooLarge(len)),
                other => return other,
            }
        }
        let bytes = Arc::new(read_whole(&*source, cancel)?);
        match render::Document::open(bytes.clone(), password) {
            Ok(doc) => Ok(Self {
                sizes: doc.sizes(),
                engine: Engine::Hayro {
                    doc,
                    bytes,
                    password: password.map(Arc::from),
                    system: Mutex::default(),
                },
            }),
            Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => {
                Err(Fail::Encrypted)
            }
            Err(error) => {
                log::info!("pdf: hayro can't open this file ({error}), asking the system");
                let source = Arc::new(Shared(bytes));
                let doc = Self::open_with_system(source, password, cancel);
                let doc = doc.map_err(|fail| match fail {
                    Fail::Cancelled | Fail::Encrypted => fail,
                    _ => Fail::Damaged,
                })?;
                if let Engine::System(_, text) = &doc.engine {
                    text.held.store(len as usize, Relaxed);
                }
                Ok(doc)
            }
        }
    }

    /// Opens a PDF with `Windows.Data.Pdf` only: for comparing, and for files that are too large for memory. Blocks.
    /// `Unsupported` on other systems.
    pub fn open_with_system(
        source: Arc<dyn ByteSource>,
        password: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Self, Fail> {
        let system = System::open(source.clone(), password, cancel)?;
        let text = Text {
            source,
            password: password.map(Arc::from),
            doc: Mutex::default(),
            held: AtomicUsize::new(0),
        };
        Ok(Self {
            sizes: system.sizes(),
            engine: Engine::System(Arc::new(system), text),
        })
    }

    fn part(&self, page: usize, px: (u16, u16)) -> Result<Part, Fail> {
        let size = fit(*self.sizes.get(page).ok_or(Fail::Damaged)?, px);
        Ok(Part {
            full: (size.0.into(), size.1.into()),
            at: (0, 0),
            size,
        })
    }

    fn draw(&self, page: usize, part: Part, cancel: &Cancel) -> Result<Bitmap, Fail> {
        // The page is stretched to `full`, so a wild value would only waste memory.
        if page >= self.sizes.len() || part.size.0 == 0 || part.size.1 == 0 {
            return Err(Fail::Damaged);
        }
        match &self.engine {
            Engine::System(system, _) => system.render(page, part, cancel),
            Engine::Hayro { doc, .. } => match doc.render(page, part, cancel) {
                // Not for `Blocked("limit")`: what is too much for hayro takes the system its whole half minute.
                Err(Fail::Damaged) => {
                    let system = self.system(cancel)?.ok_or(Fail::Damaged)?;
                    system.render(page, part, cancel)
                }
                other => other,
            },
        }
    }

    /// The system's renderer for this file. `None` where it can't read it either.
    fn system(&self, cancel: &Cancel) -> Result<Option<Arc<System>>, Fail> {
        let (bytes, password, system) = match &self.engine {
            Engine::System(system, _) => return Ok(Some(system.clone())),
            Engine::Hayro {
                bytes,
                password,
                system,
                ..
            } => (bytes, password, system),
        };
        let mut system = system.lock();
        if system.is_none() {
            let source = Arc::new(Shared(bytes.clone()));
            match System::open(source, password.as_deref(), cancel) {
                Ok(doc) => *system = Some(Arc::new(doc)),
                Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                Err(fail) => {
                    log::info!("pdf: the system can't open this file either: {fail}");
                    return Ok(None);
                }
            }
        }
        Ok(system.clone())
    }
}

impl PagedDoc for PdfDoc {
    fn page_count(&self) -> usize {
        self.sizes.len()
    }

    fn page_size(&self, page: usize) -> (f32, f32) {
        self.sizes.get(page).copied().unwrap_or((595.0, 842.0))
    }

    fn render(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Bitmap, Fail> {
        self.draw(page, self.part(page, px)?, cancel)
    }

    fn render_part(&self, page: usize, part: Part, cancel: &Cancel) -> Result<Bitmap, Fail> {
        self.draw(page, part, cancel)
    }

    fn refine(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Option<Bitmap>, Fail> {
        match &self.engine {
            Engine::Hayro { doc, .. } if doc.left_out(page) => {}
            _ => return Ok(None),
        }
        let part = self.part(page, px)?;
        let Some(system) = self.system(cancel)? else {
            return Ok(None);
        };
        match system.render(page, part, cancel) {
            Ok(bitmap) => Ok(Some(bitmap)),
            Err(Fail::Cancelled) => Err(Fail::Cancelled),
            // What `render` gave stays: it is better than nothing.
            Err(fail) => {
                log::info!("pdf: the system can't draw page {page}: {fail}");
                Ok(None)
            }
        }
    }

    fn text(&self, page: usize, cancel: &Cancel) -> Result<String, Fail> {
        if page >= self.sizes.len() {
            return Err(Fail::Damaged);
        }
        match &self.engine {
            Engine::Hayro { doc, .. } => doc.text(page, cancel),
            Engine::System(_, text) => text.page(page, cancel),
        }
    }

    fn byte_len(&self) -> usize {
        let held = match &self.engine {
            Engine::Hayro { doc, bytes, .. } => bytes.len() + doc.byte_len(),
            // What the helper process holds is gone a few seconds after the last page.
            Engine::System(_, text) => text.held.load(Relaxed),
        };
        held + size_of_val(&*self.sizes)
    }
}

/// Up to which size a file is read whole before its first page is drawn.
fn most_in_memory(reach: Reach) -> u64 {
    match reach {
        Reach::Remote => IN_MEMORY_REMOTE,
        Reach::Share => IN_MEMORY_SHARE,
        Reach::Local | Reach::CloudPlaceholder => IN_MEMORY,
    }
}

/// Whether the file ends as a PDF does, with the place of its list of objects. One that was cut off while it was copied
/// doesn't.
fn has_end(source: &dyn ByteSource, cancel: &Cancel) -> Result<bool, Fail> {
    /// Readers look for it in the last 1,024 bytes. Some programs leave more behind it.
    const TAIL: u64 = 16 << 10;
    const WORD: &[u8] = b"startxref";
    let tail = source.read_up_to(source.len().saturating_sub(TAIL), TAIL as usize, cancel)?;
    Ok(tail.windows(WORD.len()).any(|word| word == WORD))
}

/// Whether a file on a share is read whole for hayro after the system refused it, or what is said instead. `readable` fails
/// if the server is gone, which the system tells no differently from a damaged file.
fn second_look(
    refused: Fail,
    len: u64,
    readable: impl FnOnce() -> Result<(), Fail>,
) -> Result<(), Fail> {
    match refused {
        // About passwords the system is right, missing or wrong: hayro said the same of files with each kind of protection.
        // The file would be read only to ask for the same password. Of protection by AES-256 with revision 6, which it
        // doesn't know, the system says something else.
        Fail::Cancelled | Fail::Encrypted => Err(refused),
        _ if len > SECOND_LOOK_SHARE => readable().and(Err(Fail::TooLarge(len))),
        _ => Ok(()),
    }
}

/// The document's bytes for a second reader, without a copy.
struct Shared(Arc<Vec<u8>>);

impl ByteSource for Shared {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn local_path(&self) -> Option<&std::path::Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> std::io::Result<usize> {
        if cancel.is_cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let rest = usize::try_from(offset)
            .ok()
            .and_then(|offset| self.0.get(offset..))
            .unwrap_or_default();
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }

    fn reach(&self) -> Reach {
        Reach::Local
    }
}

/// Reads all of a source, in pieces so that cancelling works in between.
pub(crate) fn read_whole(source: &dyn ByteSource, cancel: &Cancel) -> Result<Vec<u8>, Fail> {
    const PIECE: usize = 4 << 20;
    let len = usize::try_from(source.len()).map_err(|_| Fail::TooLarge(source.len()))?;
    let mut bytes = vec![0; len];
    for (i, piece) in bytes.chunks_mut(PIECE).enumerate() {
        source.read_exact_at((i * PIECE) as u64, piece, cancel)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
