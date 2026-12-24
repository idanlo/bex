//! Draws a scene with Direct2D and DirectWrite, in software, into a bitmap in memory.
//!
//! No graphics device is involved: slides are drawn on worker threads while the window uses the GPU, and a page's
//! worth of vector drawing takes a few milliseconds on the CPU anyway.
//!
//! | Module | Holds |
//! | --- | --- |
//! | `canvas` | Shapes: outlines, fills, lines, arrowheads, shadows |
//! | `pictures` | Decoding pictures at the size they are drawn, and keeping them |
//! | `metafile` | EMF and WMF pictures, played by GDI |
//! | `fonts` | Which installed font stands for a name in the deck |
//! | `typeset` | Paragraphs: layout, bullets, tabs, columns |
//!
//! This is the only part of `pptx` with unsafe code. Everything in it is a call to a COM interface or to GDI; the
//! notes on each block say what the call relies on.

mod canvas;
mod fonts;
mod metafile;
mod pictures;
mod typeset;

use std::{
    io,
    sync::{Mutex, OnceLock, PoisonError},
};

use windows::Win32::{
    Graphics::{
        Direct2D::{
            Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT},
            D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
            D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            D2D1_RENDER_TARGET_USAGE_NONE, D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
            WICBitmapCacheOnLoad,
        },
    },
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage},
};
use windows_core::Result as WinResult;

use super::{
    geometry::Matrix,
    package::Package,
    scene::{Measure, Scene, TextBody},
};
use crate::api::{Bitmap, Cancel, Fail};
use pictures::Pictures;
use typeset::Typesetter;

/// The factories everything is made with. One set serves the whole process.
struct Tools {
    d2d: ID2D1Factory,
    wic: IWICImagingFactory,
    type_: Typesetter,
}

// SAFETY: Direct2D's factory is created multi-threaded, DirectWrite's is shared, and both are documented as callable
// from any thread. WIC objects are free-threaded, and `CoIncrementMTAUsage` keeps the apartment they live in for as
// long as the process does, whatever threads come and go.
unsafe impl Send for Tools {}
// SAFETY: as above.
unsafe impl Sync for Tools {}

impl Tools {
    fn new() -> WinResult<Tools> {
        // SAFETY: creates factories; no pointers of ours are involved. The apartment stays on purpose: giving the
        // cookie back would pull it from under the factories.
        unsafe {
            CoIncrementMTAUsage()?;
            Ok(Tools {
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?,
                wic: CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?,
                type_: Typesetter::new()?,
            })
        }
    }

    fn get() -> Result<&'static Tools, Fail> {
        static TOOLS: OnceLock<WinResult<Tools>> = OnceLock::new();
        TOOLS
            .get_or_init(Tools::new)
            .as_ref()
            .map_err(|error| fail(error.clone()))
    }

    /// An empty bitmap and something to draw on it with.
    fn sheet(&self, width: u32, height: u32) -> WinResult<(IWICBitmap, ID2D1RenderTarget)> {
        let format = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        // SAFETY: both factories are alive, and the structures passed by pointer outlive the calls.
        unsafe {
            let bitmap = self.wic.CreateBitmap(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )?;
            let target = self.d2d.CreateWicBitmapRenderTarget(&bitmap, &format)?;
            Ok((bitmap, target))
        }
    }
}

/// A bitmap's pixels, premultiplied.
fn pixels(bitmap: &IWICBitmap, width: u32, height: u32) -> WinResult<Vec<u8>> {
    let mut bytes = vec![0; width as usize * height as usize * 4];
    // SAFETY: the bitmap is `width` by `height` pixels of four bytes, so the buffer holds all of it; a null
    // rectangle means the whole bitmap.
    unsafe { bitmap.CopyPixels(std::ptr::null(), width * 4, &mut bytes)? };
    Ok(bytes)
}

fn fail(error: windows_core::Error) -> Fail {
    log::warn!("pptx: drawing failed: {error}");
    Fail::Io(io::Error::other(error))
}

/// Draws the slides of one deck, and keeps the pictures that come up again.
pub struct Painter {
    tools: &'static Tools,
    pictures: Mutex<Pictures>,
    metafiles: bool,
}

impl Painter {
    /// `metafiles`: whether EMF and WMF pictures may be drawn. Not in files from the internet.
    pub fn new(metafiles: bool) -> Result<Painter, Fail> {
        Ok(Painter {
            metafiles,
            tools: Tools::get()?,
            pictures: Mutex::default(),
        })
    }

    /// Draws a scene at a size in pixels that has the slide's proportions. Marks the scene as simplified if it
    /// holds a picture that cannot be read.
    pub fn paint(
        &self,
        scene: &mut Scene,
        package: &Package,
        (width, height): (u32, u32),
        cancel: &Cancel,
    ) -> Result<Bitmap, Fail> {
        let (bitmap, target) = self.tools.sheet(width, height).map_err(fail)?;
        // Rounding to whole pixels can make the two differ by a little. Stretching is less visible than a gap.
        let scale = (width as f32 / scene.size.0, height as f32 / scene.size.1);
        let mut canvas = canvas::Canvas {
            tools: self.tools,
            pictures: &self.pictures,
            package,
            cancel,
            metafiles: self.metafiles,
            target,
            base: Matrix::scale(scale.0, scale.1),
            scale: scale.0.max(scale.1),
            simplified: false,
            shadow_budget: canvas::SHADOW_BUDGET,
        };
        canvas.scene(scene)?;
        scene.simplified |= canvas.simplified;
        let bytes = pixels(&bitmap, width, height).map_err(fail)?;
        // The sheet starts white, so every pixel is opaque and premultiplied or not is the same.
        Bitmap::from_bgra(width, height, bytes).ok_or(Fail::Damaged)
    }

    pub fn byte_len(&self) -> usize {
        self.pictures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .byte_len()
    }
}

impl Measure for Painter {
    fn measure(&self, body: &TextBody, width: f32) -> (f32, f32) {
        self.tools
            .type_
            .set(body, width)
            .map_or((0.0, 0.0), |text| (text.width, text.height))
    }
}

/// Decodes a picture file, made smaller if it does not fit into `px`.
pub fn decode(bytes: &[u8], px: (u16, u16)) -> Option<Bitmap> {
    let frame = pictures::Frame::open(&Tools::get().ok()?.wic, bytes).ok()?;
    let (w, h) = (frame.size.0 as f32, frame.size.1 as f32);
    let scale = (f32::from(px.0) / w).min(f32::from(px.1) / h).min(1.0);
    let side = |length: f32| (length * scale).round().max(1.0) as u32;
    let pixels = frame
        .pixels(None, (side(w), side(h)), &Cancel::new())
        .ok()?;
    Bitmap::from_premultiplied_bgra(pixels.size.0, pixels.size.1, pixels.bytes)
}
