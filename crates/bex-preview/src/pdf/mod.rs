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
//! hayro can't read, and files too large to hold in memory.

mod fonts;
mod render;
mod text;
#[cfg(windows)]
mod win;

pub(crate) use text::is_rtl;

use std::sync::Arc;

use hayro::hayro_syntax::{DecryptionError, LoadPdfError};
use parking_lot::Mutex;

use crate::api::{
    Bitmap, ByteSource, Cancel, Content, Cost, Fail, FileKind, PagedDoc, Part, Provider, Reach,
    Request, Tier, fit,
};

/// hayro wants the whole file in memory, so larger ones go to the system, which reads what it needs.
const IN_MEMORY: u64 = 128 << 20;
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
    System(Arc<System>),
}

#[cfg(windows)]
type System = win::Document;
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
        let whole = match source.reach() {
            Reach::Remote => IN_MEMORY_REMOTE,
            _ => IN_MEMORY,
        };
        if source.len() > whole {
            let len = source.len();
            return Self::open_with_system(source, password, cancel).map_err(|fail| match fail {
                Fail::Unsupported => Fail::TooLarge(len),
                other => other,
            });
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
                Self::open_with_system(source, password, cancel).map_err(|fail| match fail {
                    Fail::Cancelled | Fail::Encrypted => fail,
                    _ => Fail::Damaged,
                })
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
        let system = System::open(source, password, cancel)?;
        Ok(Self {
            sizes: system.sizes(),
            engine: Engine::System(Arc::new(system)),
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
            Engine::System(system) => system.render(page, part, cancel),
            Engine::Hayro { doc, .. } => match doc.render(page, part, cancel) {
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
            Engine::System(system) => return Ok(Some(system.clone())),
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
        match &self.engine {
            Engine::Hayro { doc, .. } if page < self.sizes.len() => doc.text(page, cancel),
            // `Windows.Data.Pdf` draws and nothing else.
            _ => Err(Fail::Unsupported),
        }
    }

    fn byte_len(&self) -> usize {
        let held = match &self.engine {
            Engine::Hayro { doc, bytes, .. } => bytes.len() + doc.byte_len(),
            // The system keeps to itself what it holds.
            Engine::System(_) => 4 << 20,
        };
        held + size_of_val(&*self.sizes)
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
