//! Documents and slides: a column of pages, of which only the visible ones are drawn.

use std::{ops::Range, sync::Arc};

use bex_preview::{FileKind, PagedDoc, api::fit, pipeline::Preview};
use bex_ui::{ActiveTheme as _, Scrollbar, TypeExt as _};
use gpui::{
    AnyElement, App, Bounds, Context, Corners, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, canvas, div, point, prelude::FluentBuilder as _, px, size, white,
};

use super::{PADDING, Stage, device, strip};
use crate::previews::Place;

/// Lines of text longer than this are hard to follow: a page in Quick Look is not wider.
const WIDEST_PAGE: Pixels = px(760.);
const GAP: Pixels = px(12.);

#[derive(Default)]
pub(super) struct PagesView {
    pub scroll: ScrollHandle,
    pub count: usize,
    pub current: usize,
    /// The slides of a presentation, and not the pages of a document that is wider than high.
    pub slides: bool,
    pub strip: strip::Strip,
    /// Where each page starts and how high it is.
    pages: Vec<(Pixels, Pixels)>,
    /// How high all of it is.
    height: Pixels,
    /// What `pages` was made for.
    laid_out: Option<(usize, (u16, u16), Pixels)>,
}

impl PagesView {
    pub fn reset(&mut self, cx: &mut App) {
        self.strip.reset(cx);
        *self = Self::default();
    }

    pub fn turn(&mut self, by: isize) {
        let to = self.current.saturating_add_signed(by);
        self.go_to(to.min(self.count.saturating_sub(1)));
    }

    pub fn go_to(&mut self, page: usize) {
        let Some((top, height)) = self.pages.get(page).copied() else {
            return;
        };
        // What is lower than the space stands in the middle of it.
        let above = ((self.scroll.bounds().size.height - height) / 2.).max(PADDING);
        let y = (top - above).clamp(px(0.), self.scroll.max_offset().y.max(px(0.)));
        self.scroll.set_offset(point(self.scroll.offset().x, -y));
        self.current = page;
    }

    fn visible(&self, view: Pixels) -> Range<usize> {
        let from = -self.scroll.offset().y;
        let first = self
            .pages
            .partition_point(|(top, height)| *top + *height <= from);
        let end = self.pages.partition_point(|(top, _)| *top < from + view);
        let first = first.min(self.count.saturating_sub(1));
        first..end.clamp((first + 1).min(self.count), self.count)
    }

    /// The page that has the most of the screen.
    fn most_visible(&self, visible: Range<usize>, view: Pixels) -> usize {
        let from = -self.scroll.offset().y;
        let share = |page: &usize| {
            let (top, height) = self.pages[*page];
            let seen = (top + height).min(from + view) - top.max(from);
            // Of a page that is all there, all of it counts, however low it is.
            ((seen / height.max(px(1.))).max(seen / view.max(px(1.))) * 1000.) as i32
        };
        let first = visible.start;
        visible
            .max_by_key(|page| (share(page), std::cmp::Reverse(*page)))
            .unwrap_or(first)
    }

    /// Finds the place of every page for a size. The page that was read stays where it is.
    fn lay_out(
        &mut self,
        doc: &dyn PagedDoc,
        px_box: (u16, u16),
        view: Pixels,
        one_each: bool,
        scale: f32,
    ) {
        let key = (
            doc.page_count(),
            px_box,
            if one_each { view } else { px(0.) },
        );
        if self.laid_out == Some(key) {
            return;
        }
        let same_zoom = self
            .laid_out
            .is_none_or(|(_, before, _)| before.0 == px_box.0);
        let before = self
            .pages
            .get(self.current)
            .map(|page| -self.scroll.offset().y - page.0);
        self.laid_out = Some(key);
        self.count = key.0;
        self.pages.clear();
        let mut top = PADDING;
        for page in 0..self.count {
            let height = px(f32::from(fit(doc.page_size(page), px_box).1) / scale);
            if one_each && height < view {
                // Each slide has the space for itself, and the wheel goes from one to the next.
                let space = view * page as f32;
                self.pages.push((space + (view - height) / 2., height));
                top = space + view;
            } else {
                self.pages.push((top, height));
                top += height + GAP;
            }
        }
        self.height = if one_each { top } else { top - GAP + PADDING };
        // A zoom has moved the position already.
        if let Some(before) = before
            && same_zoom
        {
            let top = self.pages.get(self.current).map_or(px(0.), |page| page.0);
            self.scroll
                .set_offset(point(px(0.), -(top + before).max(px(0.))));
        }
    }
}

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn PagedDoc>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let count = doc.page_count();
    if count == 0 {
        return div().into_any_element();
    }
    let scale = window.scale_factor();
    let zoom = stage.zoom_now(cx);
    let mut space = stage.previews.read(cx).box_of(stage.place);
    let landscape = doc.page_size(0).0 > doc.page_size(0).1;
    let in_front = stage.place == Place::QuickLook;
    // A strip of small pages beside the large one, as in the program they are from.
    let with_strip = in_front && count > 1;
    if with_strip {
        space.0 = space.0.saturating_sub(device(strip::WIDTH, scale)).max(16);
    }
    // The first page is drawn for the box of a picture. If that is as wide as the column all pages can have it, and
    // otherwise the pages of a letter would be too small to read.
    let widest = match in_front {
        false => space.0,
        true => space.0.min(device(WIDEST_PAGE, scale)),
    };
    let first = fit(doc.page_size(0), space);
    let px_box = if first.0 >= widest || landscape {
        space
    } else {
        (widest, widest.saturating_mul(4))
    };
    let larger = |side: u16| (f32::from(side) * zoom).min(8_000.) as u16;
    let px_box = (larger(px_box.0), larger(px_box.1));

    let measured = stage.area.bounds().size.height;
    // Not measured yet: about what the box says.
    let height = match measured > px(1.) {
        true => measured,
        false => px(f32::from(space.1) / scale) + PADDING * 2.,
    };
    let slides = stage.previews.read(cx).view().kind == Some(FileKind::Pptx);
    let view = &mut stage.pages;
    view.slides = slides;
    view.lay_out(doc.as_ref(), px_box, height, with_strip && landscape, scale);
    let visible = view.visible(height);
    view.current = view.most_visible(visible.clone(), height);
    let tops: Vec<Pixels> = visible.clone().map(|page| view.pages[page].0).collect();
    let end = view.height;
    let scroll = view.scroll.clone();
    // Everything fits: it stands in the middle.
    let shift = ((height - end) / 2.).max(px(0.));

    let leads = stage.leads(cx);
    let pictures: Vec<_> = stage.previews.update(cx, |previews, _| {
        if leads && let Some(session) = previews.session() {
            session.show_pages(visible.clone(), px_box);
        }
        match previews.view().preview {
            Some(Preview::Pages(pages)) => visible
                .clone()
                .map(|page| {
                    let picture = pages.page(page).map(|p| p.image.image.clone());
                    (picture, pages.is_broken(page))
                })
                .collect(),
            _ => Vec::new(),
        }
    });
    let theme = cx.theme();
    let edge = theme.colors.card_stroke_color_default;
    let widest = visible
        .clone()
        .map(|page| px(f32::from(fit(doc.page_size(page), px_box).0) / scale))
        .fold(px(0.), Pixels::max);
    let pages = visible.clone().zip(tops).zip(pictures);
    let pages = pages.map(|((page, top), (picture, broken))| {
        let (w, h) = fit(doc.page_size(page), px_box);
        let on_screen = size(px(f32::from(w) / scale), px(f32::from(h) / scale));
        let drawn = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let at = Bounds {
                    origin: window.pixel_snap_point(bounds.origin),
                    size: on_screen,
                };
                if let Some(picture) = &picture {
                    window
                        .paint_image(at, at, Corners::default(), picture.clone(), 0, false)
                        .ok();
                }
                window.paint_quad(gpui::outline(at, edge, gpui::BorderStyle::Solid));
            },
        );
        let sheet = div()
            .relative()
            .flex_none()
            .w(on_screen.width)
            .h(on_screen.height)
            // Paper is white in the dark theme too, also before it is printed on.
            .bg(white())
            .child(drawn.size_full())
            .when(broken, |sheet| {
                sheet.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .type_list(&theme.fonts)
                        .text_color(gpui::rgb(0x5C5C5C))
                        .child("This page can't be shown."),
                )
            });
        div()
            .absolute()
            .top(top + shift)
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(sheet)
    });
    let column = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .relative()
        .child(
            div()
                .id("pages")
                .size_full()
                .overflow_scroll()
                .track_scroll(&scroll)
                .child(
                    div()
                        .relative()
                        .min_w_full()
                        .w(widest)
                        .h(end + shift * 2.)
                        .children(pages),
                ),
        )
        .child(Scrollbar::vertical(stage.id("scroll"), &scroll))
        .when(zoom > 1., |all| {
            all.child(Scrollbar::horizontal(stage.id("scroll_across"), &scroll))
        });
    let strip = with_strip.then(|| strip::render(stage, doc, window, cx));
    div()
        .size_full()
        .flex()
        .children(strip)
        .child(column)
        .into_any_element()
}

/// The title of the page: "Page 3 of 12, Budget". The text of a page is read from the file, which takes too long here.
pub(super) fn text_of(stage: &Stage, doc: &dyn PagedDoc) -> SharedString {
    let page = stage.pages.current;
    let name = if stage.pages.slides { "Slide" } else { "Page" };
    let mut text = format!("{name} {} of {}", page + 1, doc.page_count());
    if let Some(label) = doc.label(page) {
        text += ", ";
        text += &label;
    }
    text.into()
}
