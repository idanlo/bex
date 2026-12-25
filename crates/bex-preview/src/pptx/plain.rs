//! Stands in for the painter where there is no Direct2D: a sheet in the slide's background colour, text measured by
//! rule of thumb. Enough to run the reading of a deck in tests on the Mac.

use super::{
    color::Color,
    package::Package,
    scene::{Estimate, Fill, Measure, Scene, TextBody},
};
use crate::api::{Bitmap, Cancel, Fail};

pub struct Painter;

impl Painter {
    pub fn new(_metafiles: bool) -> Result<Painter, Fail> {
        Ok(Painter)
    }

    pub fn paint(
        &self,
        scene: &mut Scene,
        _package: &Package,
        (width, height): (u32, u32),
        cancel: &Cancel,
    ) -> Result<Bitmap, Fail> {
        if cancel.is_cancelled() {
            return Err(Fail::Cancelled);
        }
        let color = match &scene.background {
            Fill::Solid(color) => *color,
            Fill::Gradient(gradient) => gradient.stops.first().map_or(Color::WHITE, |stop| stop.1),
            _ => Color::WHITE,
        };
        let [r, g, b] = color.bytes();
        let pixels = [b, g, r, 255].repeat(width as usize * height as usize);
        Bitmap::from_bgra(width, height, pixels).ok_or(Fail::Damaged)
    }

    pub fn byte_len(&self) -> usize {
        0
    }
}

impl Measure for Painter {
    fn measure(&self, body: &TextBody, width: f32) -> (f32, f32) {
        Estimate.measure(body, width)
    }
}

/// Whether this thread works behind all others: not here.
pub fn is_low() -> bool {
    false
}

/// Decodes nothing here.
pub fn decode(_bytes: &[u8], _px: (u16, u16)) -> Option<Bitmap> {
    None
}
