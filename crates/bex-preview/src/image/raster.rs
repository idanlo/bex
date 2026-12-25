//! Pictures through the `image` crate: on the Mac, and on Windows where there is no codec.

use std::sync::Arc;

use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits};

use super::{Decoded, Header, check_size, fit};
use crate::{
    api::{Bitmap, ByteSource, Cancel, Fail, FileKind},
    source::WindowReader,
};

fn format(kind: FileKind) -> Option<ImageFormat> {
    Some(match kind {
        FileKind::Jpeg => ImageFormat::Jpeg,
        FileKind::Png => ImageFormat::Png,
        FileKind::Gif => ImageFormat::Gif,
        FileKind::Bmp => ImageFormat::Bmp,
        FileKind::Tiff => ImageFormat::Tiff,
        FileKind::Ico => ImageFormat::Ico,
        FileKind::WebP => ImageFormat::WebP,
        _ => return None,
    })
}

/// Most of these decoders unpack all of a picture before it is made smaller, some with sixteen bits for each colour.
/// Larger ones than this would push everything else out of memory.
const MOST_UNPACKED: u64 = 512 << 20;

/// Whether there is a decoder here. Elsewhere there is no other to choose.
#[cfg(windows)]
pub fn knows(kind: FileKind) -> bool {
    format(kind).is_some()
}

fn fail(error: ImageError, cancel: &Cancel) -> Fail {
    if cancel.is_cancelled() {
        return Fail::Cancelled;
    }
    match error {
        ImageError::Limits(_) => Fail::Blocked("limit"),
        ImageError::Unsupported(_) => Fail::Unsupported,
        // A file that ends too early is damaged, not unreadable.
        ImageError::IoError(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => e.into(),
        _ => Fail::Damaged,
    }
}

fn open(
    source: &Arc<dyn ByteSource>,
    kind: FileKind,
    cancel: &Cancel,
) -> Result<impl ImageDecoder, Fail> {
    let format = format(kind).ok_or(Fail::Unsupported)?;
    let mut reader =
        ImageReader::with_format(WindowReader::new(source.clone(), cancel.clone()), format);
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(MOST_UNPACKED);
    reader.limits(limits);
    reader.into_decoder().map_err(|e| fail(e, cancel))
}

pub fn header(
    source: &Arc<dyn ByteSource>,
    kind: FileKind,
    cancel: &Cancel,
) -> Result<Header, Fail> {
    let mut decoder = open(source, kind, cancel)?;
    let (w, h) = decoder.dimensions();
    let turned = decoder.orientation().is_ok_and(|o| o.to_exif() >= 5);
    Ok(Header {
        size: if turned { (h, w) } else { (w, h) },
        frames: 1,
    })
}

pub fn decode(
    source: &Arc<dyn ByteSource>,
    kind: FileKind,
    px: (u32, u32),
    cancel: &Cancel,
) -> Result<Decoded, Fail> {
    let mut decoder = open(source, kind, cancel)?;
    let size = decoder.dimensions();
    check_size(size)?;
    if decoder.total_bytes() > MOST_UNPACKED {
        return Err(Fail::Blocked("limit"));
    }
    let orientation = decoder.orientation().map_or(1, |o| o.to_exif());
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| fail(e, cancel))?;
    let px = if orientation >= 5 { (px.1, px.0) } else { px };
    let to = fit(size, px);
    if to != size {
        picture = picture.thumbnail_exact(to.0, to.1);
    }
    let mut pixels = picture.into_rgba8().into_raw();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let bitmap: Bitmap = super::upright(to, pixels, orientation.into()).ok_or(Fail::Damaged)?;
    Ok(Decoded {
        bitmap,
        // Where Windows has given up on the picture, it may still know the header better.
        header: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::{Content, Provider, Request, Tier},
        image::{Pictures, exif},
        testing::request,
    };
    use std::io::Cursor;

    fn encode(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        picture.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// Red at the top left, green at the top right, blue below.
    fn sample(width: u32, height: u32) -> DynamicImage {
        image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb(match (x < width / 2, y < height / 2) {
                (true, true) => [255, 0, 0],
                (false, true) => [0, 255, 0],
                _ => [0, 0, 255],
            })
        })
        .into()
    }

    fn load(tier: Tier, req: &Request) -> Result<Bitmap, Fail> {
        let mut got = None;
        Pictures.load(tier, req, &mut |content| got = Some(content))?;
        match got {
            Some(Content::Image(bitmap)) => Ok(bitmap),
            other => panic!("{other:?}"),
        }
    }

    fn at(bitmap: &Bitmap, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * bitmap.width() + x) * 4) as usize;
        *bitmap.bytes()[at..].first_chunk().unwrap()
    }

    #[test]
    fn every_format_at_the_size_asked_for() {
        for (name, format) in [
            ("a.png", ImageFormat::Png),
            ("a.gif", ImageFormat::Gif),
            ("a.bmp", ImageFormat::Bmp),
            ("a.tif", ImageFormat::Tiff),
            ("a.webp", ImageFormat::WebP),
            ("a.jpg", ImageFormat::Jpeg),
        ] {
            let req = request(encode(&sample(400, 300), format), name, (100, 100));
            let bitmap = load(Tier::Full, &req).unwrap();
            assert_eq!((bitmap.width(), bitmap.height()), (100, 75), "{name}");
            let [b, g, r, a] = at(&bitmap, 5, 5);
            assert!(r > 240 && g < 15 && b < 15 && a == 255, "{name}");
            let [b, _, r, _] = at(&bitmap, 90, 70);
            assert!(b > 240 && r < 15, "{name}");
            let facts = Pictures.facts(&req).unwrap();
            assert_eq!(facts[0].1.as_ref(), "400 × 300");
        }
    }

    /// A GIF of which every frame only has the part that changes. The first one too.
    #[test]
    fn a_frame_is_placed_on_its_canvas() {
        let red = image::RgbImage::from_pixel(40, 30, image::Rgb([255, 0, 0]));
        let mut gif = encode(&red.into(), ImageFormat::Gif);
        let frame = [0x2C, 0, 0, 0, 0, 40, 0, 30, 0];
        let at_frame = gif.windows(9).position(|w| w == frame).unwrap();
        gif[at_frame + 1..at_frame + 5].copy_from_slice(&[50, 0, 10, 0]);
        gif[6..10].copy_from_slice(&[100, 0, 50, 0]);
        let req = request(gif.clone(), "a.gif", (200, 200));
        let bitmap = load(Tier::Full, &req).unwrap();
        assert_eq!((bitmap.width(), bitmap.height()), (100, 50));
        for (x, y, there) in [
            (0, 0, false),
            (49, 20, false),
            (50, 10, true),
            (89, 39, true),
            (90, 39, false),
            (60, 40, false),
        ] {
            let seen = at(&bitmap, x, y);
            let wanted = if there { [0, 0, 255, 255] } else { [0; 4] };
            assert_eq!(seen[3], wanted[3], "{x},{y}");
            assert!(!there || seen == wanted, "{x},{y}: {seen:?}");
        }
        assert_eq!(Pictures.facts(&req).unwrap()[0].1.as_ref(), "100 × 50");
        // Made smaller, it is still where it was.
        let req = request(gif.clone(), "a.gif", (50, 50));
        let bitmap = load(Tier::Full, &req).unwrap();
        assert_eq!((bitmap.width(), bitmap.height()), (50, 25));
        assert_eq!(at(&bitmap, 35, 12), [0, 0, 255, 255]);
        assert_eq!(at(&bitmap, 10, 12)[3], 0);
    }

    #[test]
    fn a_huge_picture_is_not_unpacked() {
        // 16,000 by 16,000 pixels, which is within what Windows' decoders may do.
        let mut bmp = encode(&sample(4, 4), ImageFormat::Bmp);
        for side in [18, 22] {
            bmp[side..side + 4].copy_from_slice(&16_000u32.to_le_bytes());
        }
        assert!(check_size((16_000, 16_000)).is_ok());
        let source: Arc<dyn ByteSource> = Arc::new(crate::source::MemSource::new(bmp));
        let result = decode(&source, FileKind::Bmp, (100, 100), &Cancel::new());
        assert!(matches!(result, Err(Fail::Blocked("limit"))));
    }

    #[test]
    fn photos_are_turned_and_their_thumbnail_comes_first() {
        let small = encode(&sample(160, 120), ImageFormat::Jpeg);
        let mut photo = exif::tests::with_exif(
            &encode(&sample(400, 300), ImageFormat::Jpeg),
            &exif::tests::sample(true, 6, &small),
        );
        let req = request(photo.clone(), "a.jpg", (200, 200));
        let full = load(Tier::Full, &req).unwrap();
        assert_eq!((full.width(), full.height()), (150, 200));
        // Turned a quarter to the right: what was at the top left is at the top right.
        assert!(at(&full, 140, 10)[2] > 240);
        assert_eq!(Pictures.cost(Tier::Quick, &req), None);

        photo.resize(300_000, 0);
        let req = request(photo, "a.jpg", (200, 200));
        assert!(Pictures.cost(Tier::Quick, &req).is_some());
        let quick = load(Tier::Quick, &req).unwrap();
        assert_eq!((quick.width(), quick.height()), (120, 160));
        assert!(at(&quick, 110, 10)[2] > 240);
        let facts = Pictures.facts(&req).unwrap();
        assert_eq!(facts.len(), 3);
        assert_eq!(facts[1].1.as_ref(), "2026-10-04 17:20");
    }

    #[test]
    fn damaged_and_cancelled() {
        let good = encode(&sample(400, 300), ImageFormat::Png);
        let req = request(good[..good.len() / 2].to_vec(), "a.png", (100, 100));
        // Windows shows as much as there is, which is more use than being told that it isn't all.
        #[cfg(windows)]
        {
            let half = load(Tier::Full, &req).unwrap();
            assert_eq!((half.width(), half.height()), (100, 75));
            assert!(at(&half, 10, 2)[2] > 240);
        }
        #[cfg(not(windows))]
        assert!(matches!(load(Tier::Full, &req), Err(Fail::Damaged)));
        let req = request(vec![0x5A; 5000], "a.jpg", (100, 100));
        assert!(matches!(load(Tier::Full, &req), Err(Fail::Damaged)));
        let req = request(good, "a.png", (100, 100));
        req.cancel.cancel();
        assert!(matches!(load(Tier::Full, &req), Err(Fail::Cancelled)));
    }
}
