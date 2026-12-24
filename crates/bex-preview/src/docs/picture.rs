//! Pictures inside documents, decoded to the size they are shown at.

use std::io::Cursor;

use image::{DynamicImage, ImageReader, Limits, imageops::FilterType};

use crate::api::Bitmap;

/// Decodes a picture so that it is no larger than `most`. `crop` cuts parts off its left, top, right and bottom, each
/// as a share of the side. `None` if we can't read it: a metafile, or damaged.
pub fn decode(bytes: &[u8], most: (u32, u32), crop: [f32; 4]) -> Option<Bitmap> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(32_000);
    limits.max_image_height = Some(32_000);
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    let mut picture = reader.decode().ok()?;
    if crop.iter().any(|side| *side > 0.0) {
        let (w, h) = (picture.width() as f32, picture.height() as f32);
        let [left, top, right, bottom] = crop.map(|side| side.clamp(0.0, 0.99));
        let width = (w * (1.0 - left - right)) as u32;
        let height = (h * (1.0 - top - bottom)) as u32;
        if width > 0 && height > 0 {
            picture = picture.crop_imm((w * left) as u32, (h * top) as u32, width, height);
        }
    }
    let (w, h) = (picture.width(), picture.height());
    let scale =
        (f64::from(most.0.max(1)) / f64::from(w)).min(f64::from(most.1.max(1)) / f64::from(h));
    if scale < 1.0 {
        let side = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
        picture = resize(&picture, side(w), side(h));
    }
    let (w, h) = (picture.width(), picture.height());
    Bitmap::from_rgba(w, h, picture.into_rgba8().into_raw())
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
}
