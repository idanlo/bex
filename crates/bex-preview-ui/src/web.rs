//! HTML in the browser control of Windows. See `win::webview` for what is locked down.
//!
//! Until the control shows the first page, and wherever Windows has none, the source of the page is shown as text. After
//! that a page is as quick as a picture, and nothing stands in for it: the page before stays for the moment it takes.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bex_preview::model::WebDoc;
use bex_ui::{ActiveTheme as _, ThemeMode};
#[cfg(windows)]
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyElement, Bounds, Context, IntoElement as _, MouseDownEvent, ParentElement as _, Pixels,
    RenderImage, Styled as _, Task, Window, canvas, div, prelude::FluentBuilder as _,
};

use crate::{
    previews::{Place, Previews},
    stage::Stage,
    words,
};

/// The browser is six processes. They go this long after the last page.
const CLOSE_AFTER: Duration = Duration::from_secs(60);
/// A browser that did not start, or that ended by itself, is tried again after this.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// The page before stays this long at most, as it does for every other kind.
const PATIENCE: Duration = Duration::from_millis(100);
/// A menu waits no longer than this for the page to get out of its way.
const COVER_WITHIN: Duration = Duration::from_millis(250);

/// Where the control is and how it shows the page, in device pixels of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spot {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub zoom: f32,
    pub dark: bool,
    /// A click gives the page the keyboard. In Quick Look the list keeps it.
    pub takes_keyboard: bool,
}

/// How far the page moves. Pixels are those of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scroll {
    Screens(f32),
    Pixels(f32),
    Start,
    End,
}

/// What the control says.
#[derive(Debug)]
#[cfg_attr(not(windows), allow(dead_code, reason = "only the control speaks"))]
pub(crate) enum Said {
    /// The page with this number is on the screen.
    Shown(u64),
    /// Whether that page is longer than the screen.
    Scrolls(u64, bool),
    /// This PC has no WebView2.
    Missing,
    /// It has one, but it did not start or ended by itself.
    Broken,
    /// This page can't be shown.
    Failed(u64),
    /// The page as it looks now, as a PNG.
    Picture(Vec<u8>),
    /// Ctrl and the wheel over the page.
    Zoomed(f32),
    /// The page was clicked in the pane, and the keyboard is in it.
    Entered,
    /// The person pressed Escape in the page.
    Left,
}

/// What stands where a page belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Instead {
    /// Nothing. The page is there, or the one before, or it comes in a moment.
    Ground,
    Source,
}

/// The browser control of one window.
pub(crate) struct WebHost {
    owner: isize,
    #[cfg(windows)]
    browser: Option<crate::win::webview::Browser>,
    /// The page that was asked for last, and its number.
    page: Option<Arc<[u8]>>,
    number: u64,
    /// The number of the page that is on the screen.
    shown: Option<u64>,
    /// The browser has shown a page, so the next one comes at once.
    warm: bool,
    /// It did not come at once.
    late: bool,
    scrolls: bool,
    spot: Option<Spot>,
    /// Something of ours is over the page. The control would cover it, so a picture stands in.
    covered: bool,
    picture: Option<Arc<RenderImage>>,
    missing: bool,
    broken: Option<Instant>,
    /// A page that the control refused.
    failed: Option<Arc<[u8]>>,
    close: Option<Task<()>>,
    waits: Option<Task<()>>,
    covers: Option<Task<()>>,
    listen: Option<Task<()>>,
}

impl WebHost {
    pub fn new(owner: isize) -> Self {
        Self {
            owner,
            #[cfg(windows)]
            browser: None,
            page: None,
            number: 0,
            shown: None,
            warm: false,
            late: false,
            scrolls: false,
            spot: None,
            covered: false,
            picture: None,
            missing: !cfg!(windows),
            broken: None,
            failed: None,
            close: None,
            waits: None,
            covers: None,
            listen: None,
        }
    }

    pub fn owner(&self) -> isize {
        self.owner
    }

    /// Whether the next page comes at once.
    pub fn is_warm(&self) -> bool {
        self.warm
    }

    /// Whether there is no browser control for this page.
    pub fn is_missing(&self, doc: &WebDoc) -> bool {
        self.missing || self.is_broken() || is_same(&self.failed, doc)
    }

    /// Why there is no browser control, in words for the person. `None` where there is one, also if it refused this page.
    pub fn why_missing(&self) -> Option<&'static str> {
        if self.missing {
            return Some(words::NO_BROWSER);
        }
        self.is_broken().then_some(words::BROWSER_FAILS)
    }

    fn is_broken(&self) -> bool {
        self.broken
            .is_some_and(|since| since.elapsed() < RETRY_AFTER)
    }

    /// Whether this page is on the screen, or a picture of it.
    fn has(&self, doc: &WebDoc) -> bool {
        is_same(&self.page, doc) && self.shown == Some(self.number)
    }

    /// Whether this page is not on the screen yet, but will be.
    pub fn is_coming(&self, doc: &WebDoc) -> bool {
        !self.is_missing(doc) && !self.has(doc)
    }

    fn instead_of(&self, doc: &WebDoc) -> Instead {
        let soon = self.warm && !(self.late && is_same(&self.page, doc));
        match self.has(doc) || soon {
            true => Instead::Ground,
            false => Instead::Source,
        }
    }

    /// Whether the page is longer than the screen.
    pub fn can_scroll(&self) -> bool {
        self.shown == Some(self.number)
            && (self.scrolls || self.spot.is_some_and(|spot| spot.zoom > 1.))
    }

    pub fn scroll(&self, by: Scroll) {
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            browser.scroll(by);
        }
        #[cfg(not(windows))]
        let _ = by;
    }

    /// Something of Bex was clicked. If the page has the keyboard, it gives it back.
    fn take_keyboard(&self) {
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            browser.take_keyboard();
        }
    }

    /// Shows a page, or moves the one that is shown. Called whenever it is drawn. `aside`: something stands in its place, and
    /// nothing of the page before may be seen.
    pub fn show(&mut self, doc: &WebDoc, spot: Spot, aside: bool, cx: &mut Context<Previews>) {
        if self.is_missing(doc) {
            return;
        }
        self.close = None;
        // The same file with other content is another page.
        let (new, moved) = (!is_same(&self.page, doc), self.spot != Some(spot));
        if new {
            self.number += 1;
            self.page = Some(doc.bytes.clone());
            self.failed = None;
            self.late = false;
            self.scrolls = false;
            self.free_picture(cx);
        }
        self.spot = Some(spot);
        if !new && !moved {
            return;
        }
        self.start(cx);
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            match new {
                true => {
                    if self.covered {
                        browser.cover();
                    }
                    browser.show(self.number, doc.bytes.clone(), spot, aside);
                }
                false if !self.covered => browser.place(spot),
                false => {}
            }
        }
        #[cfg(not(windows))]
        let _ = aside;
        if new && self.warm {
            let number = self.number;
            self.waits = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                this.update(cx, |this, cx| this.web.is_late(number, cx))
                    .ok();
            }));
        }
    }

    fn is_late(&mut self, number: u64, cx: &mut Context<Previews>) {
        if self.number != number || self.shown == Some(number) {
            return;
        }
        self.late = true;
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            browser.blank(number);
        }
        cx.notify();
    }

    #[cfg(not(windows))]
    fn start(&mut self, _: &mut Context<Previews>) {}

    #[cfg(windows)]
    fn start(&mut self, cx: &mut Context<Previews>) {
        if self.browser.is_some() {
            return;
        }
        self.broken = None;
        let (sender, mut said) = mpsc::unbounded();
        let say = move |what: Said| _ = sender.unbounded_send(what);
        self.browser = crate::win::webview::Browser::start(self.owner, say);
        if self.browser.is_none() {
            self.broken = Some(Instant::now());
        }
        self.listen = Some(cx.spawn(async move |this, cx| {
            while let Some(what) = said.next().await {
                if this.update(cx, |this, cx| this.hear(what, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Returns whether something changed that is drawn.
    #[cfg_attr(not(windows), allow(dead_code, reason = "only the control speaks"))]
    pub fn hear(&mut self, what: Said, cx: &mut Context<Previews>) -> bool {
        match what {
            Said::Shown(number) if number == self.number && self.page.is_some() => {
                self.shown = Some(number);
                self.warm = true;
                self.waits = None;
            }
            Said::Scrolls(number, scrolls) if number == self.number => self.scrolls = scrolls,
            Said::Missing => {
                self.missing = true;
                self.close(cx);
            }
            Said::Broken => {
                self.broken = Some(Instant::now());
                self.close(cx);
            }
            Said::Failed(number) if number == self.number => self.failed = self.page.clone(),
            Said::Picture(bytes) => self.take_picture(bytes, cx),
            Said::Zoomed(zoom) => {
                // The page has this size already.
                if let Some(spot) = &mut self.spot {
                    spot.zoom = zoom;
                }
            }
            Said::Shown(_) | Said::Scrolls(..) | Said::Failed(_) | Said::Entered | Said::Left => {
                return false;
            }
        }
        true
    }

    /// Decodes the picture that stands in for the page while a menu is open.
    fn take_picture(&mut self, bytes: Vec<u8>, cx: &mut Context<Previews>) {
        if !self.covered {
            return;
        }
        let decoded = cx
            .background_executor()
            .spawn(async move { decode_png(&bytes) });
        self.waits = Some(cx.spawn(async move |this, cx| {
            let decoded = decoded.await;
            this.update(cx, |this, cx| {
                let web = &mut this.web;
                match decoded {
                    Ok(picture) if web.covered => web.picture = Some(picture),
                    Ok(_) => {}
                    Err(error) => log::debug!("no picture of the page: {error}"),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn free_picture(&mut self, cx: &mut Context<Previews>) {
        if let Some(picture) = self.picture.take() {
            cx.drop_image(picture, None);
        }
    }

    /// The picture has been drawn, or it takes too long: the page gets out of the way of the menu.
    fn conceal(&self) {
        #[cfg(windows)]
        if let Some(browser) = &self.browser
            && self.covered
        {
            browser.conceal();
        }
    }

    /// A menu or a dialog is open, or not any more.
    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Previews>) {
        if self.covered == covered {
            return;
        }
        self.covered = covered;
        #[cfg(windows)]
        match &self.browser {
            Some(browser) if covered => browser.cover(),
            Some(browser) => browser.uncover(self.spot),
            None => return,
        }
        self.covers = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COVER_WITHIN).await;
            this.update(cx, |this, cx| match covered {
                true => this.web.conceal(),
                // Behind the page by now.
                false => this.web.free_picture(cx),
            })
            .ok();
        }));
    }

    /// Another kind of file is shown, or nothing. The control stays for a while in case the next page is near.
    pub fn hide(&mut self, cx: &mut Context<Previews>) {
        if self.page.take().is_none() {
            return;
        }
        self.leave(cx);
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            browser.hide();
        }
        self.close = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSE_AFTER).await;
            this.update(cx, |this, cx| {
                this.web.close(cx);
                this.browser_changed();
            })
            .ok();
        }));
    }

    fn leave(&mut self, cx: &mut Context<Previews>) {
        self.page = None;
        self.shown = None;
        self.spot = None;
        self.late = false;
        self.waits = None;
        self.covers = None;
        self.free_picture(cx);
    }

    /// Ends the browser and its processes.
    pub fn close(&mut self, cx: &mut Context<Previews>) {
        #[cfg(windows)]
        {
            self.browser = None;
        }
        self.leave(cx);
        self.listen = None;
        self.warm = false;
        log::debug!("the browser control is closed");
    }
}

fn is_same(page: &Option<Arc<[u8]>>, doc: &WebDoc) -> bool {
    page.as_ref()
        .is_some_and(|page| Arc::ptr_eq(page, &doc.bytes))
}

impl Stage {
    /// Draws the ground for a page and tells the control where it is. `source` stands there until the first page does, or
    /// until this one does if it `stays`.
    pub(crate) fn render_web(
        &mut self,
        doc: WebDoc,
        stays: bool,
        source: impl FnOnce(&mut Context<Self>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let previews = self.previews().clone();
        let leads = previews.read(cx).leader() == self.place;
        let dark = cx.theme().mode == ThemeMode::Dark;
        let takes_keyboard = self.place == Place::Pane;
        let web = &previews.read(cx).web;
        let with_source = leads && (stays || web.instead_of(&doc) == Instead::Source);
        let picture = web.picture.clone().filter(|_| leads);
        let zoom = previews.read(cx).zoom();
        let source = with_source.then(|| source(cx));
        let place = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, cx| {
                if !leads {
                    return;
                }
                let at = window.pixel_snap_bounds(bounds);
                if let Some(picture) = picture {
                    window
                        .paint_image(at, at, Default::default(), picture, 0, false)
                        .ok();
                    let previews = previews.downgrade();
                    window.on_next_frame(move |_, cx| {
                        previews
                            .update(cx, |previews, _| previews.web.conceal())
                            .ok();
                    });
                }
                let scale = window.scale_factor();
                let whole = |side: Pixels| (side.as_f32() * scale).round() as i32;
                let spot = Spot {
                    x: whole(at.origin.x),
                    y: whole(at.origin.y),
                    width: whole(at.size.width),
                    height: whole(at.size.height),
                    zoom,
                    dark,
                    takes_keyboard,
                };
                #[cfg(windows)]
                {
                    let previews = previews.read(cx);
                    crate::win::beside::set_page(previews.web.owner(), previews.shown_file());
                }
                previews.update(cx, |previews, cx| previews.web.show(&doc, spot, stays, cx));
                // For Windows the page is a window with a keyboard of its own.
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase.capture() {
                        previews.read(cx).web.take_keyboard();
                    }
                });
            },
        )
        .absolute()
        .size_full();
        div()
            .size_full()
            .relative()
            .when_some(source, |ground, source| ground.child(source))
            .child(place)
            .into_any_element()
    }
}

/// More than any screen has: a header that says so is wrong.
const MOST_PIXELS: usize = 512 << 20;

/// The PNG that the browser control makes of the page, as GPUI draws it: blue first, and the alpha not multiplied in.
/// GPUI's own decoder brings a dozen picture formats along that nothing else needs (its feature `image` is off).
fn decode_png(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Whatever the kind, eight bits for each of grey or red, green and blue, and an alpha after them.
    decoder.set_transformations(png::Transformations::STRIP_16 | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader.output_buffer_size().filter(|n| *n <= MOST_PIXELS);
    let mut pixels = vec![0; size.ok_or("it is too large")?];
    let info = reader.next_frame(&mut pixels).map_err(|e| e.to_string())?;
    pixels.truncate(info.buffer_size());
    match info.color_type {
        png::ColorType::Rgba => {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            let grey = pixels.as_chunks::<2>().0.iter();
            pixels = grey.flat_map(|&[grey, a]| [grey, grey, grey, a]).collect();
        }
        other => return Err(format!("unexpected colours: {other:?}")),
    }
    let frame = gpui::ImageFrame::from_bgra(info.width, info.height, pixels, Duration::ZERO)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(RenderImage::from_frames([frame])))
}

/// The window that belongs to `window`, as a number. Zero where there is none.
pub(crate) fn owner(window: &Window) -> isize {
    #[cfg(windows)]
    {
        use raw_window_handle::RawWindowHandle;
        if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            return handle.hwnd.get();
        }
    }
    _ = window;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_why_a_page_is_shown_as_source() {
        let mut host = WebHost::new(0);
        host.missing = true;
        assert_eq!(host.why_missing(), Some(words::NO_BROWSER));
        host.missing = false;
        assert_eq!(host.why_missing(), None);
        host.broken = Some(Instant::now());
        assert_eq!(host.why_missing(), Some(words::BROWSER_FAILS));
        // It is tried again, and nothing is said meanwhile.
        host.broken = Instant::now().checked_sub(RETRY_AFTER);
        assert_eq!(host.why_missing(), None);
    }

    #[test]
    fn every_kind_of_png_becomes_blue_green_red_alpha() {
        use png::{BitDepth::*, ColorType::*};

        let png = |color, depth, data: &[u8]| {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(color);
            encoder.set_depth(depth);
            if color == Indexed {
                encoder.set_palette(&[1, 2, 3, 4, 5, 6][..]);
                encoder.set_trns(&[255, 7][..]);
            }
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(data).unwrap();
            drop(writer);
            bytes
        };
        let decoded = |bytes: &[u8]| {
            let picture = decode_png(bytes).unwrap();
            assert_eq!(picture.size(0).width.0, 2);
            picture.as_bytes(0).unwrap().to_vec()
        };
        // Half transparent stays as bright as it is: GPUI wants the alpha beside the colours, not in them.
        let rgba = png(Rgba, Eight, &[200, 100, 50, 255, 200, 100, 50, 128]);
        assert_eq!(decoded(&rgba), [50, 100, 200, 255, 50, 100, 200, 128]);
        let rgb = png(Rgb, Eight, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(decoded(&rgb), [3, 2, 1, 255, 6, 5, 4, 255]);
        let deep = png(Rgb, Sixteen, &[1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        assert_eq!(decoded(&deep), [3, 2, 1, 255, 6, 5, 4, 255]);
        let grey = png(Grayscale, Eight, &[9, 200]);
        assert_eq!(decoded(&grey), [9, 9, 9, 255, 200, 200, 200, 255]);
        let bits = png(Grayscale, One, &[0b0100_0000]);
        assert_eq!(decoded(&bits), [0, 0, 0, 255, 255, 255, 255, 255]);
        let palette = png(Indexed, Eight, &[0, 1]);
        assert_eq!(decoded(&palette), [3, 2, 1, 255, 6, 5, 4, 7]);

        assert!(decode_png(b"not a png").is_err());
        assert!(decode_png(&rgba[..rgba.len() - 20]).is_err());
    }
}
