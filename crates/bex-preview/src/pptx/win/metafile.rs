//! EMF and WMF pictures: recorded GDI calls, which GDI plays back.
//!
//! Pasted charts and the pictures of embedded sheets are stored this way. Playing a file's calls back is only done
//! for files that did not come from the internet (docs/research/preview.md, 7.5); the caller sees to that.

use std::io::Read;

use windows::Win32::{
    Foundation::RECT,
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteEnhMetaFile, DeleteObject, ENHMETAHEADER, GdiFlush, GetEnhMetaFileHeader,
        HBITMAP, HDC, HENHMETAFILE, HGDIOBJ, PlayEnhMetaFile, SelectObject, SetEnhMetaFileBits,
    },
    System::DataExchange::{METAFILEPICT, SetWinMetaFileBits},
};

use crate::pptx::shelf::Pixels;

/// Unpacked, no metafile in a deck is larger than this.
const MAX_BYTES: u64 = 64 << 20;
/// GDI draws hard edges, so it draws larger and the result is averaged down.
const FINER: u32 = 2;
/// The larger drawing's longest side.
const MAX_SIDE: u32 = 6000;
/// `MM_ANISOTROPIC`: the size is given and proportions may change.
const ANISOTROPIC: i32 = 8;

/// A metafile GDI has accepted.
pub struct Metafile {
    handle: HENHMETAFILE,
    /// In points.
    pub natural: (f32, f32),
}

impl Drop for Metafile {
    fn drop(&mut self) {
        // SAFETY: the handle came from GDI and is given back once.
        unsafe { _ = DeleteEnhMetaFile(Some(self.handle)) };
    }
}

impl Metafile {
    /// Reads EMF, WMF, and either of them inside gzip.
    pub fn open(bytes: &[u8]) -> Option<Metafile> {
        let mut unpacked = Vec::new();
        let bytes = if bytes.starts_with(b"\x1F\x8B") {
            flate2::read::GzDecoder::new(bytes)
                .take(MAX_BYTES)
                .read_to_end(&mut unpacked)
                .ok()?;
            &unpacked[..]
        } else {
            bytes
        };
        let word = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
        };
        let handle = if word(0)? == 1 && bytes.get(40..44)? == b" EMF" {
            // SAFETY: GDI copies the bytes, whose length the slice carries.
            unsafe { SetEnhMetaFileBits(bytes) }
        } else {
            // A WMF has no size of its own. The usual extra header gives the box and its units to the inch.
            let (size, records) = if word(0)? == 0x9AC6_CDD7 {
                let half = |at: usize| -> Option<f32> {
                    Some(f32::from(i16::from_le_bytes(
                        *bytes.get(at..)?.first_chunk()?,
                    )))
                };
                let unit = half(14)?.max(1.0);
                let side = |from: usize, to: usize| {
                    Some(((half(to)? - half(from)?).abs() / unit * 2540.0).clamp(1.0, 1e6) as i32)
                };
                ((side(6, 10)?, side(8, 12)?), bytes.get(22..)?)
            } else if matches!(word(0)?, 0x0009_0001 | 0x0009_0002) {
                ((10_000, 10_000), bytes)
            } else {
                return None;
            };
            let place = METAFILEPICT {
                mm: ANISOTROPIC,
                xExt: size.0,
                yExt: size.1,
                ..METAFILEPICT::default()
            };
            // SAFETY: GDI copies the bytes, whose length the slice carries; the structure outlives the call.
            unsafe { SetWinMetaFileBits(records, None, Some(&place)) }
        };
        if handle.is_invalid() {
            return None;
        }
        let mut file = Metafile {
            handle,
            natural: (0.0, 0.0),
        };
        let mut header = ENHMETAHEADER::default();
        // SAFETY: GDI writes at most the number of bytes it is given, which is the structure's size.
        let read = unsafe {
            GetEnhMetaFileHeader(
                file.handle,
                size_of::<ENHMETAHEADER>() as u32,
                Some(&mut header),
            )
        };
        if read == 0 {
            return None;
        }
        // The frame is in hundredths of a millimetre.
        let frame = header.rclFrame;
        let points = |from: i32, to: i32| (to.wrapping_sub(from) as f32 * 72.0 / 2540.0).abs();
        file.natural = (
            points(frame.left, frame.right).clamp(1.0, 8000.0),
            points(frame.top, frame.bottom).clamp(1.0, 8000.0),
        );
        Some(file)
    }

    /// Draws a region of it, given as fractions, at a size.
    pub fn pixels(&self, region: Option<[f32; 4]>, size: (u32, u32)) -> Option<Pixels> {
        let shrink = (MAX_SIDE as f32 / (size.0.max(size.1) * FINER) as f32).min(1.0);
        let side = |pixels: u32| ((pixels as f32 * shrink) as u32).max(1);
        let size = (side(size.0), side(size.1));
        let fine = (size.0 * FINER, size.1 * FINER);
        // Where the whole drawing goes for the region to fill the bitmap.
        let [l, t, r, b] = region.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let whole = (
            fine.0 as f32 / (r - l).max(1e-3),
            fine.1 as f32 / (b - t).max(1e-3),
        );
        let limit = |v: f32| v.clamp(-1e6, 1e6) as i32;
        let place = RECT {
            left: limit(-l * whole.0),
            top: limit(-t * whole.1),
            right: limit((1.0 - l) * whole.0),
            bottom: limit((1.0 - t) * whole.1),
        };
        // GDI knows no transparency. Drawn over white and over black, a pixel is the same where something was
        // drawn, and as different as the papers are where nothing was.
        let light = Sheet::new(fine)?.play(self, &place, 0xFF)?;
        let dark = Sheet::new(fine)?.play(self, &place, 0)?;
        let mut bytes = Vec::with_capacity(size.0 as usize * size.1 as usize * 4);
        let stride = fine.0 as usize * 4;
        let mut seen = false;
        for y in 0..size.1 as usize {
            for x in 0..size.0 as usize {
                let mut sum = [0u32; 4];
                for dy in 0..FINER as usize {
                    for dx in 0..FINER as usize {
                        let at = (y * FINER as usize + dy) * stride + (x * FINER as usize + dx) * 4;
                        let (white, black) = (&light[at..at + 3], &dark[at..at + 3]);
                        let through = white
                            .iter()
                            .zip(black)
                            .map(|(w, b)| w.saturating_sub(*b))
                            .max()
                            .unwrap_or(0);
                        let alpha = 255 - through;
                        // Over black, colours come out as they are when alpha is multiplied in.
                        for (sum, channel) in sum.iter_mut().zip(black) {
                            *sum += u32::from((*channel).min(alpha));
                        }
                        sum[3] += u32::from(alpha);
                    }
                }
                seen |= sum[3] > 0;
                bytes.extend(sum.map(|sum| (sum / (FINER * FINER)) as u8));
            }
        }
        // Drawings with only GDI+ calls play back as nothing at all.
        seen.then_some(Pixels {
            size,
            bytes,
            natural: self.natural,
        })
    }
}

/// A bitmap GDI draws on.
struct Sheet {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl Sheet {
    fn new((w, h): (u32, u32)) -> Option<Sheet> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative: rows from the top.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: the structure and the pointer written to outlive the calls. Everything created is owned by the
        // returned value, or given back here if the next step fails.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => Some(Sheet {
                    dc,
                    bitmap,
                    before: SelectObject(dc, bitmap.into()),
                    bits: bits.cast(),
                    len: w as usize * h as usize * 4,
                }),
                _ => {
                    _ = DeleteDC(dc);
                    None
                }
            }
        }
    }

    /// Fills the sheet with one shade, plays a metafile on it and returns the pixels.
    fn play(self, file: &Metafile, place: &RECT, paper: u8) -> Option<Vec<u8>> {
        // SAFETY: `bits` points to `len` bytes that GDI keeps until the bitmap is deleted, which happens after this.
        // `GdiFlush` makes sure GDI is done with them before they are read.
        unsafe {
            self.bits.write_bytes(paper, self.len);
            if !PlayEnhMetaFile(self.dc, file.handle, place).as_bool() {
                // Also what a drawing answers that skipped one call it could not do. The rest is there.
                log::debug!("pptx: a metafile did not play to its end");
            }
            _ = GdiFlush();
            Some(std::slice::from_raw_parts(self.bits, self.len).to_vec())
        }
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        // SAFETY: all three came from GDI. The bitmap has to leave the context before it can be deleted.
        unsafe {
            SelectObject(self.dc, self.before);
            _ = DeleteObject(self.bitmap.into());
            _ = DeleteDC(self.dc);
        }
    }
}
