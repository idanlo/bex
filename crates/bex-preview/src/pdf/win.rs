//! What Windows does for PDFs: `Windows.Data.Pdf` draws the pages hayro can't, and DirectWrite finds fonts.

use std::{
    ffi::c_void,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc::sync_channel,
    },
};

use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Foundation::Rect,
    Graphics::Imaging::BitmapEncoder,
    Storage::Streams::{DataReader, IRandomAccessStream, InMemoryRandomAccessStream},
    Win32::{
        Foundation::{E_NOTIMPL, S_FALSE, S_OK},
        System::{
            Com::{
                CoIncrementMTAUsage, ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE,
                STATFLAG, STATSTG, STGC, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR,
                STREAM_SEEK_SET,
            },
            Threading::{GetCurrentProcess, TerminateProcess},
            WinRT::{BSOS_DEFAULT, CreateRandomAccessStreamOverStream},
        },
    },
};
use windows_core::{HRESULT, HSTRING, Ref, Result, implement};

use super::render::wait;
use crate::api::{Bitmap, ByteSource, Cancel, Fail, Part};

const STG_E_INVALIDFUNCTION: HRESULT = HRESULT(0x8003_0001_u32 as i32);
const STG_E_ACCESSDENIED: HRESULT = HRESULT(0x8003_0005_u32 as i32);
const STG_E_READFAULT: HRESULT = HRESULT(0x8003_001E_u32 as i32);
/// `ERROR_WRONG_PASSWORD`, which is also the answer when none was given.
const WRONG_PASSWORD: HRESULT = HRESULT(0x8007_052B_u32 as i32);

/// Whether this process has opened a PDF with the system's code.
static USED: AtomicBool = AtomicBool::new(false);
/// How many times larger than asked the system draws a page, as the bits of an `f32`. On a display scaled to 150 % it
/// was 1.4 on somebody's PC, whatever the process says about its awareness of that. Learned from what comes out.
static SCALE: AtomicU32 = AtomicU32::new(1f32.to_bits());
/// Pixels by which a page may differ from the size asked for because of rounding.
const ROUNDING: u32 = 2;

/// Ends the process at once if it has used the system's PDF code, and does nothing otherwise.
///
/// That code lets go of its graphics device when its library is unloaded at the very end, when the threads of the
/// graphics driver are gone already. Intel's driver then waits for them for ever and keeps a processor busy, and the
/// process can't even be killed (found by rustyfiles on an Iris Xe). This way nothing is unloaded.
pub fn end_process_after_use(code: u8) {
    if USED.load(Relaxed) {
        // SAFETY: no requirements. Windows takes back what the process has.
        _ = unsafe { TerminateProcess(GetCurrentProcess(), code.into()) };
    }
}

/// Sees to it that a process which returns from `main` ends that way too. `std::process::exit` doesn't come by here.
fn mark_used() {
    unsafe extern "C" {
        fn atexit(function: extern "C" fn()) -> std::ffi::c_int;
    }
    extern "C" fn end() {
        end_process_after_use(0);
    }
    if !USED.swap(true, Relaxed) {
        // SAFETY: part of the C runtime that every Rust program has here. The function needs nothing that could be
        // gone by the time it is called.
        unsafe { atexit(end) };
    }
}

/// A PDF opened by the system. Its objects are agile, so any preview worker may use it.
pub struct Document {
    pdf: PdfDocument,
    /// Ends reads of the file that are still going on when the document is dropped.
    closed: Cancel,
}

impl Drop for Document {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

impl Document {
    pub fn open(
        source: Arc<dyn ByteSource>,
        password: Option<&str>,
        cancel: &Cancel,
    ) -> std::result::Result<Self, Fail> {
        join_apartment();
        mark_used();
        let closed = Cancel::new();
        let stream: IStream = SourceStream {
            source,
            position: AtomicU64::new(0),
            cancel: closed.clone(),
        }
        .into();
        // SAFETY: the stream is a valid COM object, and the function keeps its own reference to it.
        let stream: IRandomAccessStream =
            unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT) }.map_err(fail)?;
        let opening = match password {
            Some(password) => {
                PdfDocument::LoadFromStreamWithPasswordAsync(&stream, &HSTRING::from(password))
            }
            None => PdfDocument::LoadFromStreamAsync(&stream),
        }
        .map_err(fail)?;
        let (reply, answer) = sync_channel(1);
        opening
            .when(move |result| _ = reply.send(result.map_err(fail)))
            .map_err(fail)?;
        let pdf = wait(&answer, cancel).inspect_err(|_| {
            closed.cancel();
            _ = opening.Cancel();
        })?;
        Ok(Self { pdf, closed })
    }

    /// The size of every page in points. A page that can't be asked is taken for an A4 one.
    pub fn sizes(&self) -> Box<[(f32, f32)]> {
        (0..self.pdf.PageCount().unwrap_or(0))
            .map(|i| match self.pdf.GetPage(i).and_then(|page| page.Size()) {
                // Windows counts 96 to the inch.
                Ok(size) => (size.Width * 0.75, size.Height * 0.75),
                Err(_) => (595.0, 842.0),
            })
            .collect()
    }

    /// Draws a part of a page in exactly the size asked for.
    pub fn render(
        &self,
        page: usize,
        part: Part,
        cancel: &Cancel,
    ) -> std::result::Result<Bitmap, Fail> {
        join_apartment();
        let wanted = (u32::from(part.size.0), u32::from(part.size.1));
        let scale = f32::from_bits(SCALE.load(Relaxed));
        let ask = to_ask(wanted, scale);
        let bitmap = self.draw(page, part, ask, cancel)?;
        if is_near(&bitmap, wanted) {
            return Ok(exact(bitmap, wanted));
        }
        let scale = bitmap.width() as f32 / ask.0 as f32;
        if !(0.5..=8.0).contains(&scale) {
            return Ok(bitmap);
        }
        log::info!("pdf: the system draws {scale} times larger than asked");
        SCALE.store(scale.to_bits(), Relaxed);
        let bitmap = self.draw(page, part, to_ask(wanted, scale), cancel)?;
        Ok(exact(bitmap, wanted))
    }

    fn draw(
        &self,
        page: usize,
        part: Part,
        size: (u32, u32),
        cancel: &Cancel,
    ) -> std::result::Result<Bitmap, Fail> {
        let picture = InMemoryRandomAccessStream::new().map_err(fail)?;
        let drawing = self.start(page, part, size, &picture).map_err(fail)?;
        let (reply, answer) = sync_channel(1);
        drawing
            .when(move |result| _ = reply.send(result.map_err(fail)))
            .map_err(fail)?;
        wait(&answer, cancel).inspect_err(|_| _ = drawing.Cancel())?;
        let bmp = contents(&picture).map_err(fail)?;
        unpack_bmp(&bmp).ok_or(Fail::Damaged)
    }

    fn start(
        &self,
        page: usize,
        part: Part,
        size: (u32, u32),
        into: &InMemoryRandomAccessStream,
    ) -> Result<windows_future::IAsyncAction> {
        let page = self.pdf.GetPage(page as u32)?;
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(size.0)?;
        options.SetDestinationHeight(size.1)?;
        // Pages are paper in a contrast theme too, as in the other renderer.
        options.SetIsIgnoringHighContrast(true)?;
        if (u32::from(part.size.0), u32::from(part.size.1)) != part.full {
            let size = page.Size()?;
            let (x, y) = (
                size.Width / part.full.0 as f32,
                size.Height / part.full.1 as f32,
            );
            options.SetSourceRect(Rect {
                X: part.at.0 as f32 * x,
                Y: part.at.1 as f32 * y,
                Width: f32::from(part.size.0) * x,
                Height: f32::from(part.size.1) * y,
            })?;
        }
        // The only way out is an encoder, and this one just adds a header.
        options.SetBitmapEncoderId(BitmapEncoder::BmpEncoderId()?)?;
        page.RenderWithOptionsToStreamAsync(into, &options)
    }
}

/// The size to ask for in order to get this one.
fn to_ask(wanted: (u32, u32), scale: f32) -> (u32, u32) {
    let side = |side: u32| ((side as f32 / scale).round() as u32).max(1);
    (side(wanted.0), side(wanted.1))
}

fn is_near(bitmap: &Bitmap, wanted: (u32, u32)) -> bool {
    bitmap.width().abs_diff(wanted.0) <= ROUNDING && bitmap.height().abs_diff(wanted.1) <= ROUNDING
}

/// Cuts off or fills up the pixel or two that rounding made of a page. A picture that is far off stays as it is.
fn exact(bitmap: Bitmap, wanted: (u32, u32)) -> Bitmap {
    let (width, height) = (bitmap.width(), bitmap.height());
    if (width, height) == wanted || !is_near(&bitmap, wanted) {
        return bitmap;
    }
    const WHITE: u8 = 255;
    let row = wanted.0 as usize * 4;
    let mut bytes = Vec::with_capacity(row * wanted.1 as usize);
    for from in bitmap
        .bytes()
        .chunks_exact(width as usize * 4)
        .take(wanted.1 as usize)
    {
        let end = bytes.len() + row;
        bytes.extend_from_slice(&from[..row.min(from.len())]);
        bytes.resize(end, WHITE);
    }
    bytes.resize(row * wanted.1 as usize, WHITE);
    Bitmap::from_bgra(wanted.0, wanted.1, bytes).unwrap_or(bitmap)
}

fn fail(error: windows_core::Error) -> Fail {
    if error.code() == WRONG_PASSWORD {
        return Fail::Encrypted;
    }
    Fail::Io(std::io::Error::other(error))
}

/// `Windows.Data.Pdf` needs COM. This makes the multithreaded apartment exist for as long as Bex runs, and every
/// thread that hasn't chosen one is then in it.
fn join_apartment() {
    static JOINED: OnceLock<bool> = OnceLock::new();
    JOINED.get_or_init(|| {
        // SAFETY: no requirements. The cookie that would undo it is not kept, on purpose.
        unsafe { CoIncrementMTAUsage() }.is_ok()
    });
}

fn contents(stream: &InMemoryRandomAccessStream) -> Result<Vec<u8>> {
    let size = u32::try_from(stream.Size()?).unwrap_or(0);
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let loaded = reader.LoadAsync(size)?.join()?;
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

/// Takes the pixels out of an uncompressed 24 or 32 bit bitmap file. Pages are opaque.
fn unpack_bmp(file: &[u8]) -> Option<Bitmap> {
    let word = |at: usize| Some(u32::from_le_bytes(*file.get(at..)?.first_chunk()?));
    let (pixels, width, height) = (word(10)? as usize, word(18)?, word(22)? as i32);
    let depth = u16::from_le_bytes(*file.get(28..)?.first_chunk()?);
    let (rows, columns) = (height.unsigned_abs() as usize, width as usize);
    if !file.starts_with(b"BM") || !matches!(depth, 24 | 32) || rows == 0 || columns == 0 {
        return None;
    }
    let bytes = usize::from(depth / 8);
    let stride = columns.checked_mul(bytes)?.checked_next_multiple_of(4)?;
    let data = file.get(pixels..pixels.checked_add(stride.checked_mul(rows)?)?)?;
    let mut bgra = Vec::with_capacity(columns.checked_mul(rows)?.checked_mul(4)?);
    let mut push = |row: &[u8]| {
        for pixel in row[..columns * bytes].chunks_exact(bytes) {
            bgra.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    };
    // Rows go from the bottom up, unless the height says otherwise.
    if height > 0 {
        data.chunks_exact(stride).rev().for_each(&mut push);
    } else {
        data.chunks_exact(stride).for_each(&mut push);
    }
    Bitmap::from_bgra(width, rows as u32, bgra)
}

/// A [`ByteSource`] as the stream that Windows reads from.
#[implement(IStream)]
struct SourceStream {
    source: Arc<dyn ByteSource>,
    position: AtomicU64,
    cancel: Cancel,
}

impl ISequentialStream_Impl for SourceStream_Impl {
    fn Read(&self, out: *mut c_void, len: u32, read: *mut u32) -> HRESULT {
        let mut done = 0;
        let mut status = S_OK;
        if !out.is_null() && len > 0 {
            // SAFETY: the caller gives a buffer of `len` bytes that is ours until we return. It may not have been
            // written to, so it is cleared first.
            let buffer = unsafe {
                out.cast::<u8>().write_bytes(0, len as usize);
                std::slice::from_raw_parts_mut(out.cast::<u8>(), len as usize)
            };
            while done < buffer.len() {
                let at = self.position.load(Relaxed);
                match self.source.read_at(at, &mut buffer[done..], &self.cancel) {
                    Ok(0) => {
                        status = S_FALSE;
                        break;
                    }
                    Ok(n) => {
                        done += n;
                        self.position.store(at + n as u64, Relaxed);
                    }
                    Err(_) => {
                        status = STG_E_READFAULT;
                        break;
                    }
                }
            }
        }
        if !read.is_null() {
            // SAFETY: not null, and then the interface says it points to a number that takes the count.
            unsafe { read.write(done as u32) };
        }
        status
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for SourceStream_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, new: *mut u64) -> Result<()> {
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => self.position.load(Relaxed),
            _ => self.source.len(),
        };
        let position = base
            .checked_add_signed(delta)
            .ok_or(STG_E_INVALIDFUNCTION)?;
        self.position.store(position, Relaxed);
        if !new.is_null() {
            // SAFETY: not null, and then the interface says it points to a number that takes the position.
            unsafe { new.write(position) };
        }
        Ok(())
    }

    fn Stat(&self, out: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if out.is_null() {
            return Err(STG_E_INVALIDFUNCTION.into());
        }
        let stat = STATSTG {
            r#type: STGTY_STREAM.0 as u32,
            cbSize: self.source.len(),
            ..Default::default()
        };
        // SAFETY: not null, and then the interface says it points to a structure to fill in.
        unsafe { out.write(stat) };
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        Ok(SourceStream {
            source: self.source.clone(),
            position: AtomicU64::new(self.position.load(Relaxed)),
            cancel: self.cancel.clone(),
        }
        .into())
    }

    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
}

/// The fonts that are installed.
pub mod fonts {
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::{Arc, OnceLock, Weak},
    };

    use hayro::hayro_interpret::font::{FontData, StandardFont};
    use parking_lot::Mutex;
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_PROPERTY, DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_WEIGHT, DWriteCreateFactory, IDWriteFactory3, IDWriteFontSet,
        IDWriteLocalFontFileLoader,
    };
    use windows_core::{HSTRING, Interface, PCWSTR, Result};

    #[derive(Clone, Copy)]
    pub struct Style {
        pub weight: u32,
        pub italic: bool,
    }

    /// Windows' own version of one of the fourteen fonts. These files have had the same names since Windows 95.
    pub fn standard(font: StandardFont) -> Option<(FontData, u32)> {
        static FOLDER: OnceLock<PathBuf> = OnceLock::new();
        let folder = FOLDER.get_or_init(|| {
            let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            Path::new(&windows).join("Fonts")
        });
        let file = match font {
            StandardFont::Helvetica => "arial.ttf",
            StandardFont::HelveticaBold => "arialbd.ttf",
            StandardFont::HelveticaOblique => "ariali.ttf",
            StandardFont::HelveticaBoldOblique => "arialbi.ttf",
            StandardFont::TimesRoman => "times.ttf",
            StandardFont::TimesBold => "timesbd.ttf",
            StandardFont::TimesItalic => "timesi.ttf",
            StandardFont::TimesBoldItalic => "timesbi.ttf",
            StandardFont::Courier => "cour.ttf",
            StandardFont::CourierBold => "courbd.ttf",
            StandardFont::CourierOblique => "couri.ttf",
            StandardFont::CourierBoldOblique => "courbi.ttf",
            // Windows' symbol fonts are arranged differently.
            StandardFont::Symbol | StandardFont::ZapfDingBats => return None,
        };
        Some((read(folder.join(file))?, 0))
    }

    pub fn by_postscript_name(name: &str) -> Option<(FontData, u32)> {
        let name = HSTRING::from(name);
        let wanted = DWRITE_FONT_PROPERTY {
            propertyId: DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME,
            propertyValue: PCWSTR(name.as_ptr()),
            localeName: PCWSTR::null(),
        };
        // SAFETY: the name lives until after the call.
        first(unsafe { installed()?.GetMatchingFonts2(&[wanted]) })
    }

    pub fn by_family(family: &str, style: Style) -> Option<(FontData, u32)> {
        let slant = if style.italic {
            DWRITE_FONT_STYLE_ITALIC
        } else {
            DWRITE_FONT_STYLE_NORMAL
        };
        // SAFETY: plain values, and a string that lives until after the call.
        first(unsafe {
            installed()?.GetMatchingFonts(
                &HSTRING::from(family),
                DWRITE_FONT_WEIGHT(style.weight as i32),
                DWRITE_FONT_STRETCH_NORMAL,
                slant,
            )
        })
    }

    fn installed() -> Option<&'static IDWriteFontSet> {
        static INSTALLED: OnceLock<Option<IDWriteFontSet>> = OnceLock::new();
        INSTALLED
            .get_or_init(|| {
                // SAFETY: no requirements, and no apartment needed. The set is safe to share, says `windows`.
                unsafe {
                    let factory: IDWriteFactory3 =
                        DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
                    factory.GetSystemFontSet().ok()
                }
            })
            .as_ref()
    }

    fn first(found: Result<IDWriteFontSet>) -> Option<(FontData, u32)> {
        let found = found.ok()?;
        // SAFETY: the index is checked against the count, and the key belongs to `file`, which outlives its use.
        let (path, index) = unsafe {
            if found.GetFontCount() == 0 {
                return None;
            }
            let face = found.GetFontFaceReference(0).ok()?;
            let file = face.GetFontFile().ok()?;
            let loader: IDWriteLocalFontFileLoader = file.GetLoader().ok()?.cast().ok()?;
            let (mut key, mut len) = (std::ptr::null_mut(), 0);
            file.GetReferenceKey(&mut key, &mut len).ok()?;
            let mut path = vec![0; loader.GetFilePathLengthFromKey(key, len).ok()? as usize + 1];
            loader.GetFilePathFromKey(key, len, &mut path).ok()?;
            path.pop(); // the zero at the end
            (
                HSTRING::from_wide(&path).to_os_string(),
                face.GetFontFaceIndex(),
            )
        };
        Some((read(path.into())?, index))
    }

    /// Font files, shared by the documents that are open and let go with the last of them.
    fn read(path: PathBuf) -> Option<FontData> {
        static OPEN: Mutex<Option<HashMap<PathBuf, Weak<Vec<u8>>>>> = Mutex::new(None);
        let mut open = OPEN.lock();
        let open = open.get_or_insert_default();
        if let Some(font) = open.get(&path).and_then(Weak::upgrade) {
            return Some(font);
        }
        let font = Arc::new(std::fs::read(&path).ok()?);
        open.retain(|_, font| font.strong_count() > 0);
        open.insert(path, Arc::downgrade(&font));
        Some(font)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmaps() {
        let mut file = b"BM".to_vec();
        file.resize(54, 0);
        file[10] = 54;
        file[18] = 1; // width
        file[22] = 2; // height, from the bottom up
        file[28] = 24;
        file.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        let bitmap = unpack_bmp(&file).unwrap();
        assert_eq!(bitmap.bytes(), [4, 5, 6, 255, 1, 2, 3, 255]);
        assert!(unpack_bmp(&file[..60]).is_none());
        assert!(unpack_bmp(b"BM").is_none());
    }

    #[test]
    fn sizes() {
        assert_eq!(to_ask((560, 700), 1.4), (400, 500));
        assert_eq!(to_ask((1, 1), 2.5), (1, 1));
        let bitmap = |w: u32, h: u32| Bitmap::from_bgra(w, h, vec![7; (w * h * 4) as usize]);
        let page = exact(bitmap(5, 5).unwrap(), (3, 6));
        assert_eq!((page.width(), page.height()), (3, 6));
        assert_eq!(page.bytes()[4 * 3 * 5 - 1..][..2], [7, 255]);
        let page = exact(bitmap(5, 5).unwrap(), (7, 4));
        assert_eq!(page.bytes()[16..][..8], [7, 7, 7, 7, 255, 255, 255, 255]);
        let page = exact(bitmap(9, 9).unwrap(), (5, 5));
        assert_eq!(page.width(), 9, "too far off");
    }
}
