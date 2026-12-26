//! Pictures inside documents, decoded to the size they are shown at.

use std::sync::Arc;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, imageops::FilterType};
use parking_lot::Mutex;

use crate::{
    api::{Bitmap, Cancel},
    source::{MemSource, WindowReader},
};

/// No side may be longer, in pixels.
const LONGEST: u32 = 32_000;
/// Nor may a picture take more than this when it is unpacked.
const LARGEST: u64 = 256 << 20;

/// A picture file whose header has been read.
pub struct Picture {
    bytes: Arc<[u8]>,
    size: (u32, u32),
    unpacked: u64,
    shrinks: bool,
}

impl Picture {
    /// `None` if we can't read it: a metafile, damaged, or larger than anybody needs.
    pub fn look(bytes: Vec<u8>) -> Option<Self> {
        let bytes: Arc<[u8]> = Arc::from(bytes);
        let reader = reader(bytes.clone(), Cancel::new())?;
        let format = reader.format()?;
        let decoder = reader.into_decoder().ok()?;
        let (size, unpacked) = (decoder.dimensions(), decoder.total_bytes());
        drop(decoder);
        (unpacked <= LARGEST && size.0 > 0 && size.1 > 0).then(|| Self {
            shrinks: cfg!(windows) && format == ImageFormat::Jpeg && shrinks(&bytes),
            bytes,
            size,
            unpacked,
        })
    }

    /// The part that is left after cropping, as its left top corner and its size.
    fn cut(&self, crop: [f32; 4]) -> ((u32, u32), (u32, u32)) {
        let whole = ((0, 0), self.size);
        if crop.iter().all(|side| *side <= 0.0) {
            return whole;
        }
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let [left, top, right, bottom] = crop.map(|side| side.clamp(0.0, 0.99));
        let width = (w * (1.0 - left - right)) as u32;
        let height = (h * (1.0 - top - bottom)) as u32;
        if width > 0 && height > 0 {
            (((w * left) as u32, (h * top) as u32), (width, height))
        } else {
            whole
        }
    }

    /// The size it is decoded to: no larger than `most`, and never enlarged. `crop` cuts parts off its left, top, right
    /// and bottom, each as a share of the side.
    pub fn size(&self, most: (u32, u32), crop: [f32; 4]) -> (u32, u32) {
        let (_, (w, h)) = self.cut(crop);
        let across = f64::from(most.0.max(1)) / f64::from(w);
        let scale = across.min(f64::from(most.1.max(1)) / f64::from(h));
        if scale >= 1.0 {
            return (w, h);
        }
        let side = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
        (side(w), side(h))
    }

    /// What decoding it to this size takes in memory, about.
    pub fn weight(&self, to: (u32, u32)) -> usize {
        let out = u64::from(to.0) * u64::from(to.1) * 4;
        let unpacked = if self.shrinks { 0 } else { self.unpacked };
        self.bytes.len() + (out + unpacked) as usize
    }

    /// Decodes it. `alone` is held while it takes more memory than [`weight`](Self::weight) said.
    pub fn decode(
        &self,
        most: (u32, u32),
        crop: [f32; 4],
        alone: &Mutex<()>,
        cancel: &Cancel,
    ) -> Option<Bitmap> {
        let (at, from) = self.cut(crop);
        let to = self.size(most, crop);
        #[cfg(windows)]
        if self.shrinks {
            let region = (at.0, at.1, from.0, from.1);
            match crate::win::wic::decode_plain(&self.bytes, self.size, region, to, cancel) {
                Ok(bitmap) => return Some(bitmap),
                Err(crate::api::Fail::Cancelled) => return None,
                Err(e) => log::debug!("Windows can't decode a picture in a document: {e}"),
            }
        }
        let _turn = self.shrinks.then(|| alone.lock());
        if cancel.is_cancelled() {
            return None;
        }
        let mut picture = reader(self.bytes.clone(), cancel.clone())?.decode().ok()?;
        if from != self.size {
            picture = picture.crop_imm(at.0, at.1, from.0, from.1);
        }
        if to != from {
            picture = resize(&picture, to.0, to.1);
        }
        Bitmap::from_rgba(to.0, to.1, picture.into_rgba8().into_raw())
    }
}

// Uses `WindowReader` (the same reader type as `image::raster`) so `ImageReader` and its codecs are
// monomorphized once across the binary instead of twice.
fn reader(bytes: Arc<[u8]>, cancel: Cancel) -> Option<ImageReader<WindowReader>> {
    let source = Arc::new(MemSource::new(bytes));
    let mut reader = ImageReader::new(WindowReader::new(source, cancel))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(LONGEST);
    limits.max_image_height = Some(LONGEST);
    limits.max_alloc = Some(LARGEST);
    reader.limits(limits);
    Some(reader)
}

/// Whether Windows decodes a JPEG in strips and makes it smaller on the way: a plain photo. A progressive one is unpacked as
/// a whole, and so is one that has its colours one after another: that would take more memory than anybody counted. The
/// colours of one for printing come out differently.
fn shrinks(jpeg: &[u8]) -> bool {
    let mut at = 2;
    let mut colours = None;
    loop {
        let Some(&[0xFF, marker, a, b]) = jpeg.get(at..at + 4) else {
            return false;
        };
        match marker {
            0xFF => at += 1,
            // The start of the pixels, with how many of the colours are in this part.
            0xDA => return colours.is_some() && jpeg.get(at + 4).copied() == colours,
            0xD9 => return false,
            0xC2..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => return false,
            _ => {
                // Its size, and after that how many colours there are.
                if matches!(marker, 0xC0 | 0xC1) {
                    colours = jpeg.get(at + 9).copied().filter(|n| matches!(n, 1 | 3));
                    if colours.is_none() {
                        return false;
                    }
                }
                at += 2 + usize::from(u16::from_be_bytes([a, b]));
            }
        }
    }
}

/// Averaging is quick and good enough for large steps, and blurs small ones.
fn resize(picture: &DynamicImage, w: u32, h: u32) -> DynamicImage {
    if picture.width() > w * 2 {
        picture.thumbnail_exact(w, h)
    } else {
        picture.resize_exact(w, h, FilterType::Triangle)
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::Cursor;

    use super::*;

    /// A PNG whose left half is red and whose right half is blue.
    pub fn png(w: u32, h: u32) -> Vec<u8> {
        let picture = image::RgbaImage::from_fn(w, h, |x, _| {
            image::Rgba(if x < w / 2 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            })
        });
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// A photo, as a camera makes it.
    pub fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let picture = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 90])
        });
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn decode(bytes: &[u8], most: (u32, u32), crop: [f32; 4]) -> Option<Bitmap> {
        let picture = Picture::look(bytes.to_vec())?;
        let bitmap = picture.decode(most, crop, &Mutex::new(()), &Cancel::new())?;
        let size = (bitmap.width(), bitmap.height());
        assert_eq!(size, picture.size(most, crop), "as was said before");
        Some(bitmap)
    }

    #[test]
    fn sizes_and_crops() {
        let file = png(100, 50);
        let whole = decode(&file, (1000, 1000), [0.0; 4]).unwrap();
        assert_eq!((whole.width(), whole.height()), (100, 50), "never enlarged");
        assert_eq!(whole.bytes()[..4], [0, 0, 255, 255]);
        let small = decode(&file, (20, 1000), [0.0; 4]).unwrap();
        assert_eq!((small.width(), small.height()), (20, 10));
        let right = decode(&file, (1000, 1000), [0.5, 0.0, 0.0, 0.0]).unwrap();
        assert_eq!((right.width(), right.height()), (50, 50));
        assert_eq!(right.bytes()[..4], [255, 0, 0, 255]);
        assert!(decode(&file[..60], (9, 9), [0.0; 4]).is_none());
        assert!(decode(b"\x01\0\0\0 EMF", (9, 9), [0.0; 4]).is_none());
        assert!(decode(&file, (9, 9), [2.0, 2.0, 2.0, 2.0]).is_some());
    }

    #[test]
    fn photos_come_out_the_same_whoever_decodes_them() {
        let file = jpeg(1200, 800);
        let picture = Picture::look(file.clone()).unwrap();
        assert_eq!(picture.shrinks, cfg!(windows));
        for (most, crop, size) in [
            ((9999, 9999), [0.0; 4], (1200, 800)),
            ((300, 9999), [0.0; 4], (300, 200)),
            ((300, 9999), [0.5, 0.0, 0.0, 0.0], (300, 400)),
        ] {
            let bitmap = decode(&file, most, crop).unwrap();
            assert_eq!((bitmap.width(), bitmap.height()), size);
            // The colours say where each pixel was.
            for (x, y) in [(0, 0), (size.0 - 1, 0), (size.0 / 2, size.1 - 1)] {
                let across = crop[0] + (1.0 - crop[0]) * (x as f32 + 0.5) / size.0 as f32;
                let down = (y as f32 + 0.5) / size.1 as f32;
                let at = ((y * size.0 + x) * 4) as usize;
                let [b, g, r, a] = bitmap.bytes()[at..at + 4] else {
                    panic!();
                };
                let near = |is: u8, wanted: f32| (f32::from(is) - wanted).abs() < 8.0;
                assert!(near(r, across * 255.0) && near(g, down * 255.0), "{x},{y}");
                assert!(near(b, 90.0) && a == 255);
            }
        }
    }

    #[test]
    fn pictures_that_are_made_to_use_up_memory() {
        // The size is in the header, behind the marker.
        let lie = |mut file: Vec<u8>, w: u16, h: u16| {
            let at = file.windows(2).position(|two| two == [0xFF, 0xC0]).unwrap();
            file[at + 5..at + 7].copy_from_slice(&h.to_be_bytes());
            file[at + 7..at + 9].copy_from_slice(&w.to_be_bytes());
            file
        };
        let small = jpeg(64, 64);
        assert!(Picture::look(lie(small.clone(), 32_001, 10)).is_none());
        assert!(Picture::look(lie(small.clone(), 10, 32_001)).is_none());
        // 300 MB, and nearly as much as is allowed.
        assert!(Picture::look(lie(small.clone(), 10_000, 10_000)).is_none());
        let large = Picture::look(lie(small, 9_000, 9_000)).unwrap();
        assert!(cfg!(windows) || large.weight((10, 10)) > 230 << 20);
        let cancel = Cancel::new();
        cancel.cancel();
        let none = large.decode((10, 10), [0.0; 4], &Mutex::new(()), &cancel);
        assert!(none.is_none());
    }

    #[test]
    fn only_plain_photos_shrink_while_they_are_decoded() {
        let plain = jpeg(80, 60);
        assert!(shrinks(&plain));
        let at = plain
            .windows(2)
            .position(|two| two == [0xFF, 0xC0])
            .unwrap();
        let mut progressive = plain.clone();
        progressive[at + 1] = 0xC2;
        assert!(!shrinks(&progressive));
        let mut print = plain.clone();
        print[at + 9] = 4;
        assert!(!shrinks(&print));
        // One colour after another.
        let start = plain.windows(2).position(|two| two == [0xFF, 0xDA]);
        let start = start.unwrap();
        let mut apart = plain.clone();
        assert_eq!(apart[start + 4], 3);
        apart[start + 4] = 1;
        assert!(!shrinks(&apart));
        for len in 0..start + 5 {
            assert!(!shrinks(&plain[..len]));
        }
    }
}
