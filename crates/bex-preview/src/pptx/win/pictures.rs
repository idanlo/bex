//! Pictures: decoded at the size they are drawn, and kept while their deck is open.
//!
//! A photo from a phone is 12 megapixels and is drawn over a third of a slide. Scaling while decoding saves most of
//! the time and nearly all of the memory.

use std::sync::Arc;

use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat8bppGray, GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppCMYK,
    GUID_WICPixelFormat32bppPBGRA, IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows_core::{Interface, Result};

use crate::api::{Cancel, Fail};

/// Pictures larger than this are not decoded (docs/research/preview.md, 7.5).
const MAX_PIXELS: u64 = 256 << 20;
/// How much a deck's pictures may take in memory.
const MAX_KEPT: usize = 32 << 20;

/// A decoded picture, premultiplied.
pub struct Pixels {
    pub size: (u32, u32),
    pub bytes: Vec<u8>,
    /// How large the file says the picture is, in points.
    pub natural: (f32, f32),
}

/// What was asked of a picture. The same question gets the same pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub part: Arc<str>,
    /// The part of the picture that is needed, as fractions.
    pub region: Option<[f32; 4]>,
    /// Pixels to make of it, or a scale from its own size in points for a picture that is repeated.
    pub size: Size,
    pub grey: bool,
    /// With an empty pixel all around, so that nothing is smeared beyond the picture's edges.
    pub framed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Pixels(u32, u32),
    Scale(f32, f32),
}

/// The pictures drawn last.
#[derive(Default)]
pub struct Pictures {
    /// Oldest first.
    kept: Vec<(Wanted, Arc<Pixels>)>,
}

impl Pictures {
    pub fn get(&mut self, wanted: &Wanted) -> Option<Arc<Pixels>> {
        let at = self.kept.iter().position(|(key, _)| key == wanted)?;
        let found = self.kept.remove(at);
        let pixels = found.1.clone();
        self.kept.push(found);
        Some(pixels)
    }

    pub fn keep(&mut self, wanted: Wanted, pixels: Arc<Pixels>) {
        if pixels.bytes.len() > MAX_KEPT / 2 {
            return;
        }
        self.kept.push((wanted, pixels));
        while self.byte_len() > MAX_KEPT {
            self.kept.remove(0);
        }
    }

    pub fn byte_len(&self) -> usize {
        self.kept.iter().map(|(_, pixels)| pixels.bytes.len()).sum()
    }
}

/// A picture file whose header has been read.
pub struct Frame<'a> {
    wic: &'a IWICImagingFactory,
    frame: IWICBitmapFrameDecode,
    pub size: (u32, u32),
    pub natural: (f32, f32),
    /// The decoder reads from this memory for as long as it lives.
    _bytes: &'a [u8],
}

impl<'a> Frame<'a> {
    pub fn open(wic: &'a IWICImagingFactory, bytes: &'a [u8]) -> Result<Frame<'a>> {
        let (mut w, mut h) = (0, 0);
        let (mut dx, mut dy) = (0.0, 0.0);
        // SAFETY: `InitializeFromMemory` keeps a pointer into `bytes`, which the returned value borrows for as long
        // as the decoder can read from it. The numbers written to are locals.
        let frame = unsafe {
            let stream = wic.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let decoder = wic.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = decoder.GetFrame(0)?;
            frame.GetSize(&mut w, &mut h)?;
            // Without a resolution of its own, a picture has 96 pixels to the inch.
            if frame.GetResolution(&mut dx, &mut dy).is_err() {
                (dx, dy) = (96.0, 96.0);
            }
            frame
        };
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
            return Err(windows_core::Error::empty());
        }
        let points = |pixels: u32, dpi: f64| {
            let dpi = if (10.0..10_000.0).contains(&dpi) {
                dpi
            } else {
                96.0
            };
            (f64::from(pixels) * 72.0 / dpi) as f32
        };
        Ok(Frame {
            wic,
            frame,
            size: (w, h),
            natural: (points(w, dx), points(h, dy)),
            _bytes: bytes,
        })
    }

    /// Decodes a region at a size, never larger than it is stored.
    pub fn pixels(
        &self,
        region: Option<[f32; 4]>,
        size: (u32, u32),
        cancel: &Cancel,
    ) -> std::result::Result<Pixels, Fail> {
        let failed = |_| Fail::Damaged;
        let mut source: IWICBitmapSource = self.frame.cast().map_err(failed)?;
        let mut from = self.size;
        // SAFETY: live interfaces; the rectangle and the formats outlive the calls.
        let format = unsafe { self.frame.GetPixelFormat() }.map_err(failed)?;
        // These can be scaled as they are, for JPEG inside the decoder. The rest is converted first: averaging
        // palette numbers or colours of transparent pixels gives nonsense.
        let plain = [
            GUID_WICPixelFormat24bppBGR,
            GUID_WICPixelFormat8bppGray,
            GUID_WICPixelFormat32bppCMYK,
        ]
        .contains(&format);
        if !plain {
            source = self.convert(&source).map_err(failed)?;
        }
        if let Some([l, t, r, b]) = region {
            let (w, h) = (from.0 as f32, from.1 as f32);
            let x = ((l * w).floor() as u32).min(from.0 - 1);
            let y = ((t * h).floor() as u32).min(from.1 - 1);
            let right = ((r * w).ceil() as u32).clamp(x + 1, from.0);
            let bottom = ((b * h).ceil() as u32).clamp(y + 1, from.1);
            let rect = WICRect {
                X: x as i32,
                Y: y as i32,
                Width: (right - x) as i32,
                Height: (bottom - y) as i32,
            };
            // SAFETY: as above; the clipper keeps its source alive itself.
            source = unsafe {
                let clipper = self.wic.CreateBitmapClipper().map_err(failed)?;
                clipper.Initialize(&source, &rect).map_err(failed)?;
                clipper.cast().map_err(failed)?
            };
            from = (right - x, bottom - y);
        }
        let to = (size.0.clamp(1, from.0), size.1.clamp(1, from.1));
        if to != from {
            // SAFETY: as above.
            source = unsafe {
                let scaler = self.wic.CreateBitmapScaler().map_err(failed)?;
                scaler
                    .Initialize(&source, to.0, to.1, WICBitmapInterpolationModeFant)
                    .map_err(failed)?;
                scaler.cast().map_err(failed)?
            };
        }
        if plain {
            source = self.convert(&source).map_err(failed)?;
        }
        // In strips, so that a large picture nobody waits for any more is given up soon.
        let stride = to.0 as usize * 4;
        let mut bytes = vec![0; stride * to.1 as usize];
        let rows = to.1.div_ceil(8).max(64);
        for (index, strip) in bytes.chunks_mut(stride * rows as usize).enumerate() {
            if cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            let rect = WICRect {
                X: 0,
                Y: (index as u32 * rows) as i32,
                Width: to.0 as i32,
                Height: (strip.len() / stride) as i32,
            };
            // SAFETY: the strip holds exactly the rows of the rectangle, which lies inside the source.
            unsafe { source.CopyPixels(&rect, stride as u32, strip) }.map_err(failed)?;
        }
        Ok(Pixels {
            size: to,
            bytes,
            natural: self.natural,
        })
    }

    fn convert(&self, source: &IWICBitmapSource) -> Result<IWICBitmapSource> {
        // SAFETY: live interfaces, and a format that is a constant.
        unsafe {
            let converter = self.wic.CreateFormatConverter()?;
            converter.Initialize(
                source,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            converter.cast()
        }
    }
}

impl Pixels {
    /// Shades of grey, as bright as the colours were.
    pub fn grey(&mut self) {
        for pixel in self.bytes.as_chunks_mut::<4>().0 {
            let [b, g, r] = [pixel[0], pixel[1], pixel[2]].map(u32::from);
            let light = ((r * 54 + g * 183 + b * 19) / 256) as u8;
            pixel[..3].fill(light);
        }
    }

    /// Puts one empty pixel around the picture.
    pub fn frame(&mut self) {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let mut bytes = vec![0; (w + 2) * (h + 2) * 4];
        for (from, to) in self
            .bytes
            .chunks_exact(w * 4)
            .zip(bytes.chunks_exact_mut((w + 2) * 4).skip(1))
        {
            to[4..4 + w * 4].copy_from_slice(from);
        }
        self.bytes = bytes;
        self.size = (self.size.0 + 2, self.size.1 + 2);
    }
}
