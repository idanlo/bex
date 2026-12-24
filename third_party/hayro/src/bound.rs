//! Bex: keeps what drawing a page holds in memory within bounds, and lets whoever waits for it stop it.
//!
//! `vello_cpu` records everything that is drawn and makes pixels of it at the end, so a page with many large shapes
//! grows without a limit. Here the page is painted in between and drawing goes on over the picture, which gives the
//! same pixels but for rounding. That is not possible inside a transparency group; [`WatchFn`] hears how much is held and may stop.

use crate::{GlobalState, Renderer};
use hayro_interpret::FillRule;
use kurbo::{Affine, BezPath, PathEl, Point, Rect};
use std::rc::Rc;
use std::sync::Arc;
use vello_cpu::peniko::{Extend, ImageQuality, ImageSampler};
use vello_cpu::{Image, ImageSource, Pixmap, Resources};

/// Called again and again while a page is drawn, with an estimate of the bytes held. It can unwind to stop.
pub type WatchFn = Rc<dyn Fn(usize)>;

/// Limits on what drawing a page holds in memory.
#[derive(Clone)]
pub struct Bounds {
    /// Hears how much is held, and may stop drawing.
    pub watch: Option<WatchFn>,
    /// About how many bytes a page may hold before it is painted in between.
    pub paint_at: usize,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            watch: None,
            paint_at: 96 << 20,
        }
    }
}

/// A clip that is in effect, to bring it back after painting.
pub(crate) enum Clip {
    Path(BezPath, FillRule),
    Rect(Rect, Affine),
}

impl GlobalState {
    /// Tells the watch that `bytes` more are held, or will be in a moment.
    pub(crate) fn hold(&self, bytes: usize) {
        let held = self.held.get().saturating_add(bytes);
        self.held.set(held);
        if let Some(watch) = &self.bounds.watch {
            watch(held);
        }
    }

    pub(crate) fn release(&self, bytes: usize) {
        self.held.set(self.held.get().saturating_sub(bytes));
    }
}

impl Renderer<'_> {
    /// To be called before something is drawn that will take about `bytes`.
    pub(crate) fn hold(&mut self, bytes: usize) {
        if self.held > self.global.bounds.paint_at && self.may_paint && self.groups == 0 {
            self.paint();
        }
        self.held = self.held.saturating_add(bytes);
        self.global.hold(bytes);
    }

    /// Makes pixels of what was recorded so far and goes on with them as the background.
    fn paint(&mut self) {
        let (width, height) = (self.ctx.width(), self.ctx.height());
        self.ctx.flush();
        let mut pixmap = Pixmap::new(width, height);
        // Transparent where nothing was drawn, whatever the page will stand on: blend modes don't see that either.
        self.ctx.render(&mut pixmap, &mut Resources::default());

        let state = self.ctx.take_current_state();
        self.ctx.reset();
        self.ctx.set_paint(Image {
            image: ImageSource::Pixmap(Arc::new(pixmap)),
            sampler: ImageSampler {
                x_extend: Extend::Pad,
                y_extend: Extend::Pad,
                quality: ImageQuality::Low,
                alpha: 1.0,
            },
        });
        let all = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        self.ctx.fill_rect(&all);
        self.ctx
            .set_aliasing_threshold(self.global.aliasing_threshold);
        for clip in std::mem::take(&mut self.clips) {
            match clip {
                Clip::Path(path, fill) => self.clip_to_path(path, fill),
                Clip::Rect(rect, transform) => self.clip_to_rect(rect, transform),
            }
        }
        self.ctx.restore_state(state);

        self.soft_mask_cache.clear();
        self.global.release(self.held);
        self.held = 0;
    }

    /// About how much a path takes: strips along its outline.
    pub(crate) fn path_bytes(&self, path: &BezPath, transform: Affine) -> usize {
        /// Four pixels of outline are a tile with 16 bytes of coverage, often two of them, and part of a strip.
        const PER_PIXEL: f64 = 10.0;
        const PER_PATH: f64 = 256.0;
        let most = f64::from(self.ctx.width()) + f64::from(self.ctx.height());
        let mut length = 0.0;
        let mut last = Point::ZERO;
        for element in path.elements() {
            let to = match *element {
                PathEl::MoveTo(to) => {
                    last = to;
                    continue;
                }
                PathEl::LineTo(to) | PathEl::QuadTo(_, to) | PathEl::CurveTo(_, _, to) => to,
                PathEl::ClosePath => continue,
            };
            let [a, b, c, d, _, _] = transform.as_coeffs();
            let (x, y) = (to.x - last.x, to.y - last.y);
            let (x, y) = (a * x + c * y, b * x + d * y);
            // Outside of the page nothing is kept.
            length += (x.abs() + y.abs()).min(most);
            last = to;
        }
        (length * PER_PIXEL + PER_PATH) as usize
    }
}

impl Drop for Renderer<'_> {
    fn drop(&mut self) {
        self.global.release(self.held);
    }
}
