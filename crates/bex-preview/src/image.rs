//! Pictures.
//!
//! On Windows they are decoded by WIC, which knows every format the system has a codec for and shrinks while decoding
//! (docs/research/preview.md, section 3). Elsewhere, and where Windows has no codec, by the `image` crate. SVG is drawn
//! by `resvg`, the renderer GPUI uses.

mod exif;
mod raster;
mod svg;

use std::sync::{Arc, Weak};

use parking_lot::Mutex;

pub use svg::Vectors;

use crate::{
    api::{
        Bitmap, ByteSource, Cancel, Content, Cost, Fact, Fail, FileKind, PagedDoc, Provider, Reach,
        Request, Tier,
    },
    model::{CardAction, CardReason, InfoCard},
};

/// More pixels than this are not decoded: 1 GB as BGRA (research, section 7.5).
const MOST_PIXELS: u64 = 256 << 20;

/// More pixels than this are never handed to the UI, however large the box is.
const MOST_OUTPUT: u64 = 64 << 20;

/// JPEG, PNG, GIF, BMP, TIFF, ICO, WebP, and what Windows has codecs for: HEIC, AVIF, JPEG XL, camera formats.
///
/// Quick tier: the small picture inside a photo's EXIF data. Full tier: decoded to exactly the size it is drawn at,
/// never enlarged. Animations show their first frame; a TIFF with several pages is [`Content::Pages`].
pub struct Pictures;

/// A decoded picture.
pub(crate) struct Decoded {
    pub bitmap: Bitmap,
    /// What [`header`] says, if the decoder came by it.
    pub header: Option<Header>,
}

/// What a picture's header says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Header {
    /// As it is seen: turned if the camera was.
    pub size: (u32, u32),
    /// Pages of a TIFF, frames of a GIF, sizes of an icon.
    pub frames: u32,
}

/// The size of a picture that keeps its proportions, fits into `px` and is never larger than it is.
pub(crate) fn fit(size: (u32, u32), px: (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let mut scale = (f64::from(px.0.max(1)) / w)
        .min(f64::from(px.1.max(1)) / h)
        .min(1.0);
    let pixels = w * h * scale * scale;
    if pixels > MOST_OUTPUT as f64 {
        scale *= (MOST_OUTPUT as f64 / pixels).sqrt();
    }
    let side = |s: f64| (s * scale).round().max(1.0) as u32;
    (side(w), side(h))
}

pub(crate) fn check_size((width, height): (u32, u32)) -> Result<(), Fail> {
    match u64::from(width) * u64::from(height) {
        0 => Err(Fail::Damaged),
        pixels if pixels > MOST_PIXELS => Err(Fail::Blocked("limit")),
        _ => Ok(()),
    }
}

/// Turns and flips pixels the way EXIF orientation 1 to 8 says they have to be to look upright.
pub(crate) fn upright(
    (width, height): (u32, u32),
    pixels: Vec<u8>,
    orientation: u16,
) -> Option<Bitmap> {
    if !(2..=8).contains(&orientation) {
        return Bitmap::from_bgra(width, height, pixels);
    }
    let (w, h) = (width as usize, height as usize);
    let (across, down) = if orientation >= 5 { (h, w) } else { (w, h) };
    let source = pixels.as_chunks::<4>().0;
    if source.len() != w * h {
        return None;
    }
    let mut out = Vec::with_capacity(pixels.len());
    for y in 0..down {
        for x in 0..across {
            let (from_x, from_y) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            out.extend_from_slice(&source[from_y * w + from_x]);
        }
    }
    Bitmap::from_bgra(across as u32, down as u32, out)
}

/// Decodes frame `frame` to fit into `px`. The best decoder there is, then the next.
pub(crate) fn decode(
    source: &Arc<dyn ByteSource>,
    kind: FileKind,
    frame: u32,
    px: (u32, u32),
    cancel: &Cancel,
) -> Result<Decoded, Fail> {
    #[cfg(windows)]
    match crate::win::wic::decode(source, frame, px, cancel) {
        // No codec, or none that likes this file.
        Err(Fail::Unsupported | Fail::Damaged) if raster::knows(kind) && frame == 0 => {}
        other => return other,
    }
    if frame > 0 {
        return Err(Fail::Unsupported);
    }
    raster::decode(source, kind, px, cancel)
}

fn header(source: &Arc<dyn ByteSource>, kind: FileKind, cancel: &Cancel) -> Result<Header, Fail> {
    #[cfg(windows)]
    match crate::win::wic::header(source, cancel) {
        Err(Fail::Unsupported | Fail::Damaged) if raster::knows(kind) => {}
        other => return other,
    }
    raster::header(source, kind, cancel)
}

/// The header of the file that was decoded last. The facts about a picture are asked for right after it was decoded, and to
/// find its header Windows goes through all of some files again: the 47 MB of a PNG, every frame of a GIF.
static LAST: Mutex<Option<(Weak<dyn ByteSource>, Header)>> = Mutex::new(None);

fn remember(source: &Arc<dyn ByteSource>, header: Header) {
    *LAST.lock() = Some((Arc::downgrade(source), header));
}

/// The header of this very file as it was opened, if it is the one that was decoded last.
fn remembered(source: &Arc<dyn ByteSource>) -> Option<Header> {
    let last = LAST.lock();
    let (of, header) = last.as_ref()?;
    // As long as there is a weak one, no other source gets its place in memory.
    std::ptr::addr_eq(of.as_ptr(), Arc::as_ptr(source)).then_some(*header)
}

/// What to install when Windows has no codec for a kind, as the Store calls it.
fn codec(kind: FileKind) -> Option<&'static str> {
    Some(match kind {
        FileKind::Heif => "HEVC Video Extensions",
        FileKind::Avif => "AV1 Video Extension",
        FileKind::JpegXl => "JPEG XL Image Extension",
        FileKind::CameraRaw => "Raw Image Extension",
        FileKind::WebP => "Webp Image Extensions",
        _ => return None,
    })
}

/// Whether the codec for a kind is there, tried with a tiny picture that is known to be good. Its errors don't tell:
/// a damaged file and a missing codec bring the same ones. `false` for kinds without such a picture.
fn codec_works(kind: FileKind) -> bool {
    let sample: &[u8] = match kind {
        FileKind::Heif => include_bytes!("image/samples/hevc.heic"),
        FileKind::Avif => include_bytes!("image/samples/av1.avif"),
        _ => return false,
    };
    let sample: Arc<dyn ByteSource> = Arc::new(crate::source::MemSource::new(sample));
    decode(&sample, kind, 0, (64, 64), &Cancel::new()).is_ok()
}

/// Whether a file ends before its picture does, like a download that broke off. Decoders show what there is of it and say
/// nothing. `false` where that can't be told.
fn ends_early(source: &dyn ByteSource, kind: FileKind, cancel: &Cancel) -> Result<bool, Fail> {
    const STEP: usize = 1 << 20;
    let len = source.len();
    let tail = source.read_up_to(len.saturating_sub(12), 12, cancel)?;
    let mut at;
    match kind {
        FileKind::Jpeg if !tail.ends_with(b"\xFF\xD9") => {
            // Phones put more after the picture, so its end can be anywhere. In the picture itself the two bytes of the
            // end never stand side by side, but the small one before it has an end of its own.
            at = 2;
            loop {
                let head = source.read_up_to(at, 4, cancel)?;
                match *head {
                    [0xFF, 0xDA, ..] => break,
                    [0xFF, marker, a, b] if marker >= 0xC0 => {
                        at += 2 + u64::from(u16::from_be_bytes([a, b]));
                    }
                    [0xFF, 0xFF, ..] => at += 1,
                    _ => return Ok(false),
                }
            }
            loop {
                let part = source.read_up_to(at, STEP, cancel)?;
                if memchr::memmem::find(&part, b"\xFF\xD9").is_some() {
                    return Ok(false);
                }
                if part.len() < STEP {
                    return Ok(true);
                }
                at += STEP as u64 - 1;
            }
        }
        FileKind::Png if !tail.windows(4).any(|four| four == b"IEND") => {
            at = 8;
            while at < len {
                match *source.read_up_to(at, 8, cancel)? {
                    [_, _, _, _, b'I', b'E', b'N', b'D'] => return Ok(false),
                    [a, b, c, d, ..] => {
                        at += 12 + u64::from(u32::from_be_bytes([a, b, c, d]));
                    }
                    _ => return Ok(true),
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn px(req: &Request) -> (u32, u32) {
    (req.key.px.0.into(), req.key.px.1.into())
}

/// How much of a file is read to find its EXIF data.
const HEAD: usize = 64 << 10;

impl Provider for Pictures {
    fn name(&self) -> &'static str {
        "image"
    }

    fn handles(&self, kind: FileKind) -> bool {
        use FileKind::*;
        matches!(
            kind,
            Jpeg | Png | Gif | Bmp | Tiff | Ico | WebP | Heif | Avif | JpegXl | CameraRaw
        )
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        use FileKind::*;
        let len = req.source.len();
        if tier == Tier::Quick {
            // A small file has no picture inside, and is decoded nearly as fast.
            let worth = matches!(req.kind, Jpeg | CameraRaw) && len > 200_000;
            return worth.then_some(Cost::Fast);
        }
        // From the measurements in section 3: what 30 ms are enough for.
        let fast = match req.kind {
            Jpeg => 6 << 20,
            Png | Tiff => 1 << 20,
            WebP | Avif => 300 << 10,
            Gif => 4 << 20,
            Bmp | Ico => 32 << 20,
            _ => 0,
        };
        Some(match req.source.reach() {
            Reach::Remote if len > 1 << 20 => Cost::Heavy,
            Reach::Local | Reach::CloudPlaceholder if len <= fast => Cost::Fast,
            _ => Cost::Slow,
        })
    }

    fn load(&self, tier: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        if tier == Tier::Quick {
            let head = req.source.read_up_to(0, HEAD, &req.cancel)?;
            let exif = exif::find(&head).unwrap_or_default();
            let (from, len) = exif.thumbnail.ok_or(Fail::Unsupported)?;
            let inside = req.source.read_up_to(from, len, &req.cancel)?;
            let inside: Arc<dyn ByteSource> = Arc::new(crate::source::MemSource::new(inside));
            let small = decode(&inside, FileKind::Jpeg, 0, px(req), &req.cancel)?.bitmap;
            let size = (small.width(), small.height());
            // Some cameras store it with black bars or as a dot. Better nothing than something wrong.
            if size.0.min(size.1) < 40 {
                return Err(Fail::Unsupported);
            }
            let small = upright(size, small.into_bytes(), exif.orientation).ok_or(Fail::Damaged)?;
            emit(Content::Image(small));
            return Ok(());
        }
        if req.kind == FileKind::Tiff && req.key.part == 0 {
            let header = header(&req.source, req.kind, &req.cancel)?;
            remember(&req.source, header);
            if header.frames > 1 {
                emit(Content::Pages(Arc::new(PictureBook::open(req, header)?)));
                return Ok(());
            }
        }
        match decode(&req.source, req.kind, req.key.part, px(req), &req.cancel) {
            Ok(picture) => {
                if let Some(header) = picture.header.filter(|_| req.key.part == 0) {
                    remember(&req.source, header);
                }
                emit(Content::Image(picture.bitmap));
            }
            Err(Fail::Unsupported) => {
                let missing = codec(req.kind).filter(|_| !codec_works(req.kind));
                let codec = missing.ok_or(Fail::Damaged)?;
                emit(Content::Card(InfoCard {
                    reason: Some(CardReason::MissingCodec(codec.into())),
                    actions: vec![CardAction::ShowAsHex],
                    ..InfoCard::default()
                }));
            }
            Err(other) => return Err(other),
        }
        Ok(())
    }

    fn facts(&self, req: &Request) -> Result<Vec<Fact>, Fail> {
        let header = match remembered(&req.source) {
            Some(header) => header,
            None => header(&req.source, req.kind, &req.cancel)?,
        };
        let mut facts: Vec<Fact> = Vec::new();
        let mut fact = |label: &str, value: String| facts.push((label.into(), value.into()));
        fact(
            "Dimensions",
            format!("{} × {}", header.size.0, header.size.1),
        );
        if header.frames > 1 {
            let label = match req.kind {
                FileKind::Tiff => "Pages",
                FileKind::Ico => "Sizes",
                _ => "Frames",
            };
            fact(label, header.frames.to_string());
        }
        if req.source.reach() == Reach::Local
            && ends_early(&*req.source, req.kind, &req.cancel).unwrap_or(false)
        {
            fact("Problem", "The end of the file is missing".into());
        }
        if matches!(req.kind, FileKind::Jpeg | FileKind::CameraRaw) {
            let head = req.source.read_up_to(0, HEAD, &req.cancel)?;
            let exif = exif::find(&head).unwrap_or_default();
            if let Some(taken) = exif.taken {
                fact("Date taken", taken);
            }
            if let Some(camera) = exif.camera {
                fact("Camera", camera);
            }
        }
        Ok(facts)
    }
}

/// A TIFF with several pages, as scanners and fax programs make them.
struct PictureBook {
    source: Arc<dyn ByteSource>,
    kind: FileKind,
    sizes: Vec<(f32, f32)>,
}

impl PictureBook {
    fn open(req: &Request, header: Header) -> Result<Self, Fail> {
        // A page in a TIFF is listed by walking the file, so a hostile one could claim millions.
        let count = header.frames.min(5000);
        #[cfg(windows)]
        let sizes = crate::win::wic::page_sizes(&req.source, count, &req.cancel)?;
        #[cfg(not(windows))]
        let sizes =
            vec![(header.size.0 as f32 * 0.75, header.size.1 as f32 * 0.75); count as usize];
        Ok(Self {
            source: req.source.clone(),
            kind: req.kind,
            sizes,
        })
    }
}

impl PagedDoc for PictureBook {
    fn page_count(&self) -> usize {
        self.sizes.len()
    }

    fn page_size(&self, page: usize) -> (f32, f32) {
        self.sizes.get(page).copied().unwrap_or((612.0, 792.0))
    }

    fn render(&self, page: usize, px: (u16, u16), cancel: &Cancel) -> Result<Bitmap, Fail> {
        let page = u32::try_from(page).map_err(|_| Fail::Unsupported)?;
        let px = (px.0.into(), px.1.into());
        Ok(decode(&self.source, self.kind, page, px, cancel)?.bitmap)
    }

    fn text(&self, _: usize, _: &Cancel) -> Result<String, Fail> {
        Ok(String::new()) // a scan has none
    }

    fn byte_len(&self) -> usize {
        self.sizes.len() * size_of::<(f32, f32)>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_and_never_enlarges() {
        assert_eq!(fit((8000, 6000), (1000, 1000)), (1000, 750));
        assert_eq!(fit((16, 16), (1000, 1000)), (16, 16));
        assert_eq!(fit((1200, 14000), (1000, 1000)), (86, 1000));
        assert_eq!(fit((100_000, 1), (1000, 1000)), (1000, 1));
        assert_eq!(fit((0, 0), (0, 0)), (1, 1));
        let (w, h) = fit((60_000, 60_000), (65_535, 65_535));
        assert!(u64::from(w) * u64::from(h) <= MOST_OUTPUT + 20_000);
    }

    #[test]
    fn a_header_is_remembered_for_its_own_file_only() {
        let open = || -> Arc<dyn ByteSource> { Arc::new(crate::source::MemSource::new(&b"a"[..])) };
        let header = Header {
            size: (3, 2),
            frames: 7,
        };
        let (one, other) = (open(), open());
        remember(&one, header);
        assert_eq!(remembered(&other), None);
        // Other tests may have remembered theirs meanwhile, but never as this one's.
        assert!(remembered(&one).is_none_or(|found| found == header));
        drop(one);
        assert_eq!(remembered(&open()), None);
    }

    #[test]
    fn a_picture_that_breaks_off_is_noticed() {
        let early = |bytes: &[u8], kind| {
            let source = crate::testing::request(bytes.to_vec(), "a", (10, 10)).source;
            ends_early(&*source, kind, &Cancel::new()).unwrap()
        };
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 6, 0xFF, 0xD9, 1, 2];
        jpeg.extend([0xFF, 0xDA, 0, 4, 1, 2]);
        jpeg.extend([0x55; 3000]);
        assert!(early(&jpeg, FileKind::Jpeg));
        jpeg.extend([0xFF, 0xD9]);
        assert!(!early(&jpeg, FileKind::Jpeg));
        jpeg.extend([7; 500]);
        assert!(!early(&jpeg, FileKind::Jpeg), "more after the end is fine");

        let mut png = b"\x89PNG\r\n\x1A\n".to_vec();
        png.extend([0, 0, 0, 100]);
        png.extend(b"IDAT");
        png.extend([1; 60]);
        assert!(early(&png, FileKind::Png));
        png.extend([1; 44]);
        assert!(early(&png, FileKind::Png));
        png.extend([0, 0, 0, 0]);
        png.extend(b"IEND");
        png.extend([1, 2, 3, 4]);
        assert!(!early(&png, FileKind::Png));
        png.extend([1; 90]);
        assert!(!early(&png, FileKind::Png));
        assert!(!early(b"", FileKind::Jpeg) && !early(&[1; 50], FileKind::Gif));
    }

    #[test]
    fn a_missing_codec_and_a_damaged_file_are_different() {
        use crate::testing::request;
        let load = |req: &Request| {
            let mut last = None;
            let result = Pictures.load(Tier::Full, req, &mut |content| last = Some(content));
            (last, result)
        };
        for (name, kind, sample) in [
            (
                "a.heic",
                FileKind::Heif,
                &include_bytes!("image/samples/hevc.heic")[..],
            ),
            (
                "a.avif",
                FileKind::Avif,
                include_bytes!("image/samples/av1.avif"),
            ),
        ] {
            let mut damaged = sample.to_vec();
            damaged.truncate(sample.len() - 20);
            damaged[sample.len() - 40..].fill(0x55);
            let good = load(&request(sample.to_vec(), name, (100, 100)));
            let damaged = load(&request(damaged, name, (100, 100)));
            if codec_works(kind) {
                assert!(matches!(good, (Some(Content::Image(_)), Ok(()))));
                // Some decoders show a grey picture for it, but none may blame the codec.
                assert!(!matches!(damaged, (Some(Content::Card(_)), _)), "{name}");
            } else {
                assert!(matches!(good, (Some(Content::Card(_)), Ok(()))));
                assert!(matches!(damaged, (Some(Content::Card(_)), Ok(()))));
            }
        }
    }

    #[test]
    fn all_eight_orientations() {
        // The letter F, which looks different in each. 1 is ink.
        const F: [[u8; 3]; 4] = [[1, 1, 1], [1, 0, 0], [1, 1, 0], [1, 0, 0]];
        type Turn = fn(usize, usize) -> (usize, usize); // from upright to stored, for a 3 by 4 picture
        let stored: [(u16, (u32, u32), Turn); 8] = [
            (1, (3, 4), |x, y| (x, y)),
            (2, (3, 4), |x, y| (2 - x, y)),
            (3, (3, 4), |x, y| (2 - x, 3 - y)),
            (4, (3, 4), |x, y| (x, 3 - y)),
            (5, (4, 3), |x, y| (y, x)),
            (6, (4, 3), |x, y| (y, 2 - x)), // the camera was turned: the top is at the left side... of the sensor
            (7, (4, 3), |x, y| (3 - y, 2 - x)),
            (8, (4, 3), |x, y| (3 - y, x)),
        ];
        for (orientation, size, turn) in stored {
            let mut pixels = vec![0; 48];
            for (y, row) in F.iter().enumerate() {
                for (x, ink) in row.iter().enumerate() {
                    let (sx, sy) = turn(x, y);
                    pixels[(sy * size.0 as usize + sx) * 4] = *ink;
                }
            }
            let seen = upright(size, pixels, orientation).unwrap();
            assert_eq!((seen.width(), seen.height()), (3, 4), "{orientation}");
            for (y, row) in F.iter().enumerate() {
                for (x, ink) in row.iter().enumerate() {
                    assert_eq!(
                        seen.bytes()[(y * 3 + x) * 4],
                        *ink,
                        "{orientation} at {x},{y}"
                    );
                }
            }
        }
        assert!(upright((3, 3), vec![0; 4], 6).is_none());
    }
}
