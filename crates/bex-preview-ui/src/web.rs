//! HTML in the browser control of Windows. See `win::webview` for what is locked down.
//!
//! Until the control shows the page, and wherever Windows has none, the source of the page is shown as text.

use std::{path::PathBuf, sync::Arc, time::Duration};

use bex_preview::model::{CardAction, WebDoc};
use bex_ui::{ActiveTheme as _, ThemeMode};
#[cfg(windows)]
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AnyElement, Bounds, Context, Image, ImageFormat, IntoElement as _, ObjectFit,
    ParentElement as _, Pixels, Styled as _, StyledImage as _, Task, Window, canvas, div, img,
    prelude::FluentBuilder as _,
};

use crate::{
    previews::{Place, Previews},
    stage::Stage,
};

/// The browser is six processes. They go this long after the last page.
const CLOSE_AFTER: Duration = Duration::from_secs(60);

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

/// What the control says.
#[derive(Debug)]
#[cfg_attr(not(windows), allow(dead_code, reason = "only the control speaks"))]
pub(crate) enum Said {
    /// The page with this number is on the screen.
    Shown(u64),
    /// This PC has no WebView2, or it does not start.
    Missing,
    /// This page can't be shown.
    Failed(u64),
    /// The page as it looked before it was hidden, as a PNG.
    Picture(Vec<u8>),
    /// The person pressed Escape in the page.
    Left,
}

/// The browser control of one window.
pub(crate) struct WebHost {
    owner: isize,
    #[cfg(windows)]
    browser: Option<crate::win::webview::Browser>,
    /// The page that was asked for last, and its number.
    page: Option<PathBuf>,
    number: u64,
    /// The number of the page that is on the screen.
    shown: Option<u64>,
    spot: Option<Spot>,
    /// Something of ours is over the page. The control would cover it, so a picture stands in.
    covered: bool,
    picture: Option<Arc<Image>>,
    missing: bool,
    /// A page that the control refused.
    failed: Option<PathBuf>,
    close: Option<Task<()>>,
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
            spot: None,
            covered: false,
            picture: None,
            missing: !cfg!(windows),
            failed: None,
            close: None,
            listen: None,
        }
    }

    pub fn owner(&self) -> isize {
        self.owner
    }

    /// Whether there is no browser control for this page.
    pub fn is_missing(&self, doc: &WebDoc) -> bool {
        self.missing || self.failed.as_ref() == Some(&doc.file)
    }

    /// Whether this page is on the screen, or a picture of it.
    pub fn has(&self, doc: &WebDoc) -> bool {
        self.page.as_ref() == Some(&doc.file) && self.shown == Some(self.number)
    }

    /// Shows a page, or moves the one that is shown. Called whenever it is drawn.
    pub fn show(&mut self, doc: &WebDoc, spot: Spot, cx: &mut Context<Previews>) {
        if self.missing {
            return;
        }
        self.close = None;
        let (new, moved) = (
            self.page.as_ref() != Some(&doc.file),
            self.spot != Some(spot),
        );
        if new {
            self.number += 1;
            self.page = Some(doc.file.clone());
            self.picture = None;
        }
        self.spot = Some(spot);
        if new || moved {
            self.start(cx);
            #[cfg(windows)]
            if let Some(browser) = &self.browser {
                match new {
                    true => browser.show(self.number, &doc.file, spot),
                    false if !self.covered => browser.place(spot),
                    false => {}
                }
            }
        }
    }

    #[cfg(not(windows))]
    fn start(&mut self, _: &mut Context<Previews>) {}

    #[cfg(windows)]
    fn start(&mut self, cx: &mut Context<Previews>) {
        if self.browser.is_some() {
            return;
        }
        let (sender, mut said) = mpsc::unbounded();
        let say = move |what: Said| _ = sender.unbounded_send(what);
        self.browser = crate::win::webview::Browser::start(self.owner, say);
        self.missing = self.browser.is_none();
        self.listen = Some(cx.spawn(async move |this, cx| {
            while let Some(what) = said.next().await {
                if this.update(cx, |this, cx| this.web.hear(what, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    #[cfg_attr(not(windows), allow(dead_code, reason = "only the control speaks"))]
    fn hear(&mut self, what: Said, cx: &mut Context<Previews>) {
        match what {
            Said::Shown(number) if number == self.number && self.page.is_some() => {
                log::debug!("the browser control shows a page");
                self.shown = Some(number);
            }
            Said::Shown(_) => {}
            Said::Missing => {
                self.missing = true;
                self.shown = None;
            }
            Said::Failed(number) if number == self.number => self.failed = self.page.clone(),
            Said::Failed(_) => {}
            Said::Picture(bytes) if self.covered => {
                self.picture = Some(Arc::new(Image::from_bytes(ImageFormat::PNG, bytes)));
            }
            Said::Picture(_) => {}
            Said::Left => {}
        }
        cx.notify();
    }

    /// A menu or a dialog is open, or not any more.
    pub fn set_covered(&mut self, covered: bool) {
        if self.covered == covered || self.page.is_none() {
            return;
        }
        self.covered = covered;
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            match (covered, self.spot) {
                (true, _) => browser.hide(true),
                (false, Some(spot)) => browser.uncover(spot),
                (false, None) => {}
            }
        }
        if !covered {
            self.picture = None;
        }
    }

    /// Another kind of file is shown, or nothing. The control stays for a while in case the next page is near.
    pub fn hide(&mut self, cx: &mut Context<Previews>) {
        if self.page.take().is_none() {
            return;
        }
        self.shown = None;
        self.spot = None;
        self.picture = None;
        self.covered = false;
        #[cfg(windows)]
        if let Some(browser) = &self.browser {
            browser.hide(false);
        }
        self.close = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSE_AFTER).await;
            this.update(cx, |this, _| this.web.close()).ok();
        }));
    }

    /// Ends the browser and its processes.
    pub fn close(&mut self) {
        #[cfg(windows)]
        {
            self.browser = None;
        }
        self.listen = None;
        self.page = None;
        self.shown = None;
        self.spot = None;
        self.picture = None;
        log::debug!("the browser control is closed");
    }
}

impl Stage {
    /// Draws the ground for a page and tells the control where it is. `source` stands there until the page does.
    pub(crate) fn render_web(
        &mut self,
        doc: WebDoc,
        source: AnyElement,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let previews = self.previews().clone();
        let leads = previews.read(cx).leader() == self.place;
        if leads && previews.read(cx).web.is_missing(&doc) {
            self.show_source(cx);
            return source;
        }
        let dark = cx.theme().mode == ThemeMode::Dark;
        let takes_keyboard = self.place == Place::Pane;
        let web = &previews.read(cx).web;
        let ready = web.has(&doc);
        let picture = web.picture.clone();
        let zoom = previews.read(cx).zoom();
        let place = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, cx| {
                if !leads {
                    return;
                }
                let (at, scale) = (window.pixel_snap_bounds(bounds), window.scale_factor());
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
                previews.update(cx, |previews, cx| previews.web.show(&doc, spot, cx));
            },
        )
        .absolute()
        .size_full();
        div()
            .size_full()
            .relative()
            .when(!ready, |ground| ground.child(source))
            .when_some(picture, |ground, picture| {
                ground.child(img(picture).size_full().object_fit(ObjectFit::Fill))
            })
            .child(place)
            .into_any_element()
    }

    /// Shows the page's source instead of the page.
    fn show_source(&mut self, cx: &mut Context<Self>) {
        // It changes what is being drawn now, so it waits for that to end.
        let previews = self.previews().clone();
        cx.defer(move |cx| {
            previews.update(cx, |previews, cx| {
                if let Some(session) = previews.session() {
                    session.act(CardAction::ShowAsText);
                }
                cx.notify();
            });
        });
    }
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
