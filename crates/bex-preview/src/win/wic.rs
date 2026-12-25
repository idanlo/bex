//! Pictures through the Windows Imaging Component (docs/research/preview.md, section 3).

use std::{ptr::null, sync::Arc};

use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{
            WINCODEC_ERR_COMPONENTINITIALIZEFAILURE, WINCODEC_ERR_COMPONENTNOTFOUND,
            WINCODEC_ERR_UNKNOWNIMAGEFORMAT,
        },
        Graphics::Imaging::*,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{GUID, Interface, PCWSTR, w},
};

use super::stream::{self, ReadError};
use crate::{
    api::{Bitmap, ByteSource, Cancel, Fail},
    image::{Decoded, Header, check_size, fit, upright},
};

/// The factory, made once (2 ms).
fn factory() -> Result<IWICImagingFactory, Fail> {
    struct Shared(IWICImagingFactory);
    // SAFETY: WIC's objects are registered for both kinds of apartment and the factory may be used from any thread. It
    // lives in the multithreaded apartment, which `com` keeps alive as long as the process.
    unsafe impl Send for Shared {}
    static FACTORY: Mutex<Option<Shared>> = Mutex::new(None);

    super::com();
    let mut slot = FACTORY.lock();
    if let Some(shared) = &*slot {
        return Ok(shared.0.clone());
    }
    // SAFETY: a documented class with the interface it implements.
    let made: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| Fail::Io(std::io::Error::other(e.message())))?;
    *slot = Some(Shared(made.clone()));
    Ok(made)
}

/// Turns WIC's errors into ours, with what happened in the stream first.
struct Problems<'a> {
    cancel: &'a Cancel,
    read: ReadError,
}

impl Problems<'_> {
    fn fail(&self, error: windows::core::Error) -> Fail {
        if self.cancel.is_cancelled() {
            return Fail::Cancelled;
        }
        if let Some(fail) = self.read.take() {
            return fail;
        }
        let code = error.code();
        // Windows knows the formats of the Store's codecs without having them, and then can't start them. HEIF and AVIF
        // are only wrappers: the video codec below them can be missing, and says so with an error of Media Foundation
        // (0xC00Dxxxx). Damaged files bring the same errors, so this only means that it may be the codec.
        let no_codec = matches!(
            code,
            WINCODEC_ERR_COMPONENTNOTFOUND
                | WINCODEC_ERR_UNKNOWNIMAGEFORMAT
                | WINCODEC_ERR_COMPONENTINITIALIZEFAILURE
        ) || code.0 as u32 >> 16 == 0xC00D;
        log::debug!("WIC: {error}");
        if no_codec {
            Fail::Unsupported
        } else {
            Fail::Damaged
        }
    }
}

fn open<'a>(
    source: &Arc<dyn ByteSource>,
    cancel: &'a Cancel,
) -> Result<(IWICImagingFactory, IWICBitmapDecoder, Problems<'a>), Fail> {
    let factory = factory()?;
    let (stream, read) = stream::over(source.clone(), cancel.clone());
    let problems = Problems { cancel, read };
    // SAFETY: the stream lives as long as the decoder, which holds a reference to it.
    let decoder =
        unsafe { factory.CreateDecoderFromStream(&stream, null(), WICDecodeMetadataCacheOnDemand) }
            .map_err(|e| problems.fail(e))?;
    Ok((factory, decoder, problems))
}

fn size(frame: &IWICBitmapFrameDecode) -> windows::core::Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    // SAFETY: two places for numbers that live until the call returns.
    unsafe { frame.GetSize(&mut w, &mut h) }?;
    Ok((w, h))
}

/// 1 to 8. 1 if the file doesn't say, or if the codec has turned the picture already.
fn orientation(decoder: &IWICBitmapDecoder, frame: &IWICBitmapFrameDecode) -> u16 {
    // SAFETY: a call without arguments.
    let container = unsafe { decoder.GetContainerFormat() };
    // The HEIF codec, which also reads AVIF, applies the rotation itself.
    if container.is_ok_and(|format| format == GUID_ContainerFormatHeif) {
        return 1;
    }
    // SAFETY: the name is a constant and the value a place that lives until the call returns.
    let value = unsafe {
        frame.GetMetadataQueryReader().and_then(|reader| {
            let mut value = Default::default();
            reader.GetMetadataByName(w!("System.Photo.Orientation"), &mut value)?;
            Ok(value)
        })
    };
    value.ok().and_then(|v| u16::try_from(&v).ok()).unwrap_or(1)
}

/// Where a frame belongs in the picture that people see.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    canvas: (u32, u32),
    at: (u32, u32),
}

/// Frames of a GIF have only the part that changes, the first one too, and may lie anywhere on its canvas. `None` for
/// everything else, and where the file says nothing of use.
fn place(
    decoder: &IWICBitmapDecoder,
    frame: &IWICBitmapFrameDecode,
    size: (u32, u32),
) -> Option<Place> {
    // SAFETY: calls without arguments, and one with a constant name and a place for the value that lives until it
    // returns.
    let (canvas, frame) = unsafe {
        if decoder.GetContainerFormat().ok()? != GUID_ContainerFormatGif {
            return None;
        }
        (
            decoder.GetMetadataQueryReader().ok()?,
            frame.GetMetadataQueryReader().ok()?,
        )
    };
    let number = |reader: &IWICMetadataQueryReader, name: PCWSTR| {
        let mut value = Default::default();
        // SAFETY: as above.
        unsafe { reader.GetMetadataByName(name, &mut value) }.ok()?;
        u16::try_from(&value).ok().map(u32::from)
    };
    let at = (
        number(&frame, w!("/imgdesc/Left"))?,
        number(&frame, w!("/imgdesc/Top"))?,
    );
    let width = number(&canvas, w!("/logscrdesc/Width"))?;
    let height = number(&canvas, w!("/logscrdesc/Height"))?;
    // A frame that reaches over the edge makes the canvas larger, as in browsers.
    let canvas = (width.max(at.0 + size.0), height.max(at.1 + size.1));
    (canvas != size && check_size(canvas).is_ok()).then_some(Place { canvas, at })
}

/// Whether pixels of a format can be see-through.
fn has_alpha(factory: &IWICImagingFactory, format: &GUID) -> bool {
    // SAFETY: a call that only reads the id and gives back an object.
    let info = unsafe { factory.CreateComponentInfo(format) };
    info.and_then(|info| info.cast::<IWICPixelFormatInfo2>())
        // SAFETY: a call without arguments.
        .and_then(|info| unsafe { info.SupportsTransparency() })
        .is_ok_and(|yes| yes.as_bool())
}

/// An icon file holds the same picture in several sizes: the smallest one that is large enough, or the largest.
fn best_size(decoder: &IWICBitmapDecoder, count: u32, px: (u32, u32)) -> u32 {
    let want = px.0.min(px.1);
    let sizes = (0..count.min(64)).filter_map(|i| {
        // SAFETY: a frame number below the count.
        let frame = unsafe { decoder.GetFrame(i) }.ok()?;
        Some((i, size(&frame).ok()?.0))
    });
    sizes
        .min_by_key(|&(i, width)| {
            if width >= want {
                (0, width - want, i)
            } else {
                (1, want - width, i)
            }
        })
        .map_or(0, |(i, _)| i)
}

/// Where a stretch of `len` from `from` ends up when a side of `all` becomes `to` long: where it starts, and how long it
/// is. Never empty, and never outside.
fn shrink(from: u32, len: u32, all: u32, to: u32) -> (u32, u32) {
    let scale = f64::from(to) / f64::from(all.max(1));
    let edge = |at: u32| (f64::from(at) * scale).round() as u32;
    let start = edge(from).min(to.saturating_sub(1));
    let end = edge(from + len).clamp(start + 1, to.max(start + 1));
    (start, end - start)
}

/// Decodes one frame to fit into `px`, upright, as straight BGRA.
pub fn decode(
    source: &Arc<dyn ByteSource>,
    frame: u32,
    px: (u32, u32),
    cancel: &Cancel,
) -> Result<Decoded, Fail> {
    let (factory, decoder, problems) = open(source, cancel)?;
    let fail = |e| problems.fail(e);
    // SAFETY: calls on objects that live to the end of this function, with buffers and structures that outlive each
    // call. The rectangle stays inside the picture, and the buffer has a stride for each of its rows but the last, which
    // needs only its own width.
    unsafe {
        let count = decoder.GetFrameCount().map_err(fail)?;
        let icon = decoder.GetContainerFormat().map_err(fail)? == GUID_ContainerFormatIco;
        let frame = if icon && frame == 0 {
            best_size(&decoder, count, px)
        } else {
            frame
        };
        if frame >= count {
            return Err(Fail::Unsupported);
        }
        let frame = decoder.GetFrame(frame).map_err(fail)?;
        let natural = size(&frame).map_err(fail)?;
        check_size(natural)?;
        let orientation = orientation(&decoder, &frame);
        let px = if orientation >= 5 { (px.1, px.0) } else { px };
        let place = place(&decoder, &frame, natural).unwrap_or(Place {
            canvas: natural,
            at: (0, 0),
        });
        let (across, down) = place.canvas;
        // The one that was chosen of an icon is not the largest.
        let header = (!icon).then_some(Header {
            size: if orientation >= 5 {
                (down, across)
            } else {
                (across, down)
            },
            frames: count,
        });
        // All of the picture, and in it the part that the frame has.
        let (all_width, all_height) = fit(place.canvas, px);
        let (left, width) = shrink(place.at.0, natural.0, place.canvas.0, all_width);
        let (top, height) = shrink(place.at.1, natural.1, place.canvas.1, all_height);

        let mut picture: IWICBitmapSource = frame.cast().map_err(fail)?;
        if (width, height) != natural {
            let format = frame.GetPixelFormat().map_err(fail)?;
            if has_alpha(&factory, &format) {
                // Shrinking mixes neighbours. With alpha apart, the colour of see-through pixels would leak in.
                picture = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &picture)
                    .map_err(fail)?;
            }
            let scaler = factory.CreateBitmapScaler().map_err(fail)?;
            // Fant, because it lets the JPEG decoder shrink while decoding. The cubic modes take three times as long.
            scaler
                .Initialize(&picture, width, height, WICBitmapInterpolationModeFant)
                .map_err(fail)?;
            picture = scaler.cast().map_err(fail)?;
        }
        let picture =
            WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &picture).map_err(fail)?;

        let stride = all_width as usize * 4;
        let mut pixels = vec![0; stride * all_height as usize];
        // In strips, so that a decode nobody waits for any more ends early.
        const ROWS: u32 = 64;
        for row in (0..height).step_by(ROWS as usize) {
            cancel.check()?;
            let rows = ROWS.min(height - row);
            let from = (top + row) as usize * stride + left as usize * 4;
            let strip = &mut pixels[from..][..stride * (rows - 1) as usize + width as usize * 4];
            let part = WICRect {
                X: 0,
                Y: row as i32,
                Width: width as i32,
                Height: rows as i32,
            };
            picture
                .CopyPixels(&part, stride as u32, strip)
                .map_err(fail)?;
        }
        let size = (all_width, all_height);
        let bitmap = upright(size, pixels, orientation).ok_or(Fail::Damaged)?;
        Ok(Decoded { bitmap, header })
    }
}

/// Decodes a part of a picture that is in memory to `to`, as it is stored: whoever put it into a document has turned it
/// already. `size` is what its header says, and `region` the left, top, width and height of the part. For formats
/// without see-through pixels.
pub fn decode_plain(
    bytes: &[u8],
    size: (u32, u32),
    region: (u32, u32, u32, u32),
    to: (u32, u32),
    cancel: &Cancel,
) -> Result<Bitmap, Fail> {
    cancel.check()?;
    check_size(size)?;
    let factory = factory()?;
    let fail = |e: windows::core::Error| {
        log::debug!("WIC: {e}");
        Fail::Damaged
    };
    let stride = to.0 as usize * 4;
    let mut pixels = vec![0; stride * to.1 as usize];
    // SAFETY: the stream keeps a pointer into `bytes`, which outlive it and everything that is made from it here. The
    // rectangles and formats outlive the calls. Each strip has exactly the rows of its rectangle, which lies inside the
    // picture as the scaler gives it.
    unsafe {
        let stream = factory.CreateStream().map_err(fail)?;
        stream.InitializeFromMemory(bytes).map_err(fail)?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, null(), WICDecodeMetadataCacheOnDemand)
            .map_err(fail)?;
        let frame = decoder.GetFrame(0).map_err(fail)?;
        // The limits were checked for the size that somebody else read.
        if self::size(&frame).map_err(fail)? != size {
            return Err(Fail::Damaged);
        }
        let mut picture: IWICBitmapSource = frame.cast().map_err(fail)?;
        let (x, y, width, height) = region;
        if (width, height) != size {
            let part = WICRect {
                X: x as i32,
                Y: y as i32,
                Width: width as i32,
                Height: height as i32,
            };
            let clipper = factory.CreateBitmapClipper().map_err(fail)?;
            clipper.Initialize(&picture, &part).map_err(fail)?;
            picture = clipper.cast().map_err(fail)?;
        }
        if (width, height) != to {
            let scaler = factory.CreateBitmapScaler().map_err(fail)?;
            scaler
                .Initialize(&picture, to.0, to.1, WICBitmapInterpolationModeFant)
                .map_err(fail)?;
            picture = scaler.cast().map_err(fail)?;
        }
        let picture =
            WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &picture).map_err(fail)?;
        const ROWS: usize = 64;
        for (at, strip) in pixels.chunks_mut(stride * ROWS).enumerate() {
            cancel.check()?;
            let part = WICRect {
                X: 0,
                Y: (at * ROWS) as i32,
                Width: to.0 as i32,
                Height: (strip.len() / stride) as i32,
            };
            picture
                .CopyPixels(&part, stride as u32, strip)
                .map_err(fail)?;
        }
    }
    Bitmap::from_bgra(to.0, to.1, pixels).ok_or(Fail::Damaged)
}

/// What the header says. Decodes nothing.
pub fn header(source: &Arc<dyn ByteSource>, cancel: &Cancel) -> Result<Header, Fail> {
    let (_, decoder, problems) = open(source, cancel)?;
    let fail = |e| problems.fail(e);
    // SAFETY: calls without arguments, and a frame number below the count.
    unsafe {
        let frames = decoder.GetFrameCount().map_err(fail)?;
        let icon = decoder.GetContainerFormat().map_err(fail)? == GUID_ContainerFormatIco;
        let largest = if icon {
            best_size(&decoder, frames, (4096, 4096))
        } else {
            0
        };
        let frame = decoder.GetFrame(largest).map_err(fail)?;
        let own = size(&frame).map_err(fail)?;
        let (w, h) = place(&decoder, &frame, own).map_or(own, |place| place.canvas);
        let turned = orientation(&decoder, &frame) >= 5;
        Ok(Header {
            size: if turned { (h, w) } else { (w, h) },
            frames,
        })
    }
}

/// The sizes of the first `count` pages, in points.
pub fn page_sizes(
    source: &Arc<dyn ByteSource>,
    count: u32,
    cancel: &Cancel,
) -> Result<Vec<(f32, f32)>, Fail> {
    let (_, decoder, problems) = open(source, cancel)?;
    let fail = |e| problems.fail(e);
    let page = |i| {
        cancel.check()?;
        // SAFETY: a frame number, and places for numbers that live until the call returns.
        unsafe {
            let frame = decoder.GetFrame(i).map_err(fail)?;
            let (w, h) = size(&frame).map_err(fail)?;
            let (mut across, mut down) = (0.0, 0.0);
            let known = frame.GetResolution(&mut across, &mut down).is_ok();
            // Faxes have different resolutions across and down. A missing or silly one counts as a screen's.
            let points = |pixels: u32, dpi: f64| {
                let dpi = if known && (30.0..=4800.0).contains(&dpi) {
                    dpi
                } else {
                    96.0
                };
                (f64::from(pixels) * 72.0 / dpi) as f32
            };
            Ok((points(w, across), points(h, down)))
        }
    };
    (0..count).map(page).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_a_canvas() {
        assert_eq!(shrink(0, 640, 640, 200), (0, 200));
        assert_eq!(shrink(50, 40, 100, 100), (50, 40));
        assert_eq!(shrink(50, 40, 100, 50), (25, 20));
        // Too small to see, but there.
        assert_eq!(shrink(999, 1, 1000, 10), (9, 1));
        assert_eq!(shrink(3, 1, 1000, 1), (0, 1));
        for (from, len) in [(0, 7), (1, 6), (3, 3), (6, 1)] {
            for to in 1..9 {
                let (start, long) = shrink(from, len, 7, to);
                assert!(long > 0 && start + long <= to, "{from} {len} {to}");
            }
        }
    }
}
