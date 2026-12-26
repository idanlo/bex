//! Documents and slides: a column of pages, of which only the visible ones are drawn.

use std::{
    ops::Range,
    sync::{Arc, Weak},
};

use bex_preview::{FileKind, PagedDoc, api::fit, pipeline::Preview};
use bex_ui::{ActiveTheme as _, ScrollPane, Scrollbar, TypeExt as _};
use gpui::{
    AnyElement, App, Bounds, Context, Corners, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, ScrollHandle, SharedString, Size, StatefulInteractiveElement as _,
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
    /// How wide the widest page is.
    widest: Pixels,
    /// What `pages` was made for: how many, their box, and the place of each if every one has its own.
    laid_out: Option<(usize, (u16, u16), Size<Pixels>)>,
    /// The document that `pages` was made for. What was kept of a closed one stands in for it while it is opened, and the
    /// file may be another one by then. `Weak` keeps nothing of it open, but no other can get its address.
    laid_out_for: Option<Weak<dyn PagedDoc>>,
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

    /// Finds the place of every page for a size, and says how high the space for them is in `room`. The page that was read
    /// stays where it is.
    fn lay_out(
        &mut self,
        doc: &Arc<dyn PagedDoc>,
        px_box: (u16, u16),
        room: Size<Pixels>,
        one_each: bool,
        scale: f32,
    ) -> Pixels {
        let key = (
            doc.page_count(),
            px_box,
            if one_each { room } else { Size::default() },
        );
        if self.laid_out == Some(key) && is_of(&self.laid_out_for, doc) {
            return ScrollPane::view(room, self.widest).height;
        }
        let same_zoom = self
            .laid_out
            .is_none_or(|(_, before, _)| before.0 == px_box.0);
        let before = self
            .pages
            .get(self.current)
            .map(|page| -self.scroll.offset().y - page.0);
        self.laid_out = Some(key);
        self.laid_out_for = Some(Arc::downgrade(doc));
        self.count = key.0;
        let old = std::mem::take(&mut self.pages);
        let sizes = (0..self.count).map(|page| fit(doc.page_size(page), px_box));
        let sizes: Vec<_> = sizes
            .map(|(w, h)| size(px(f32::from(w) / scale), px(f32::from(h) / scale)))
            .collect();
        let widths = sizes.iter().map(|size| size.width);
        self.widest = widths.fold(px(0.), Pixels::max);
        let view = ScrollPane::view(room, self.widest).height;
        let mut top = PADDING;
        for (page, Size { height, .. }) in sizes.into_iter().enumerate() {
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
        // A zoom has moved the position already, and where no page has moved it stays as it is, across too.
        if let Some(before) = before
            && same_zoom
            && old != self.pages
        {
            let page = self.pages.get(self.current).copied();
            let (top, high) = page.unwrap_or_default();
            let y = match one_each {
                // A slide stands in the middle of its space, also after one of another shape. If the deck has become
                // shorter than that, it is the last one.
                true if high < view => view * self.current.min(self.count.saturating_sub(1)) as f32,
                true => top + before.max(-PADDING),
                false => top + before,
            };
            self.scroll.set_offset(point(px(0.), -y.max(px(0.))));
        }
        view
    }
}

/// Whether something that was made for `known` is for this document.
pub(super) fn is_of(known: &Option<Weak<dyn PagedDoc>>, doc: &Arc<dyn PagedDoc>) -> bool {
    let is_it = |known: &Weak<dyn PagedDoc>| std::ptr::addr_eq(known.as_ptr(), Arc::as_ptr(doc));
    known.as_ref().is_some_and(is_it)
}

/// Draws the pages in a place as large as `room`.
pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn PagedDoc>,
    room: Size<Pixels>,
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

    let beside = if with_strip { strip::WIDTH } else { px(0.) };
    let room = size((room.width - beside).max(px(0.)), room.height);
    // A slide is seen whole. The facts below take their part of what it was drawn for, so it is made smaller on the screen
    // and not drawn again.
    let on_screen_box = if landscape {
        let high = device(room.height - PADDING * 2., scale);
        (px_box.0, px_box.1.min(larger(high)))
    } else {
        px_box
    };
    let slides = stage.previews.read(cx).view().kind == Some(FileKind::Pptx);
    let view = &mut stage.pages;
    view.slides = slides;
    let height = view.lay_out(&doc, on_screen_box, room, with_strip && landscape, scale);
    let visible = view.visible(height);
    view.current = view.most_visible(visible.clone(), height);
    let tops: Vec<Pixels> = visible.clone().map(|page| view.pages[page].0).collect();
    let (end, widest) = (view.height, view.widest);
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
    let pages = visible.clone().zip(tops).zip(pictures);
    let pages = pages.map(|((page, top), (picture, broken))| {
        let (w, h) = fit(doc.page_size(page), on_screen_box);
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
    let content = div()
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
        );
    let bars = ScrollPane::new(content, Scrollbar::vertical(stage.id("scroll"), &scroll)).across(
        Scrollbar::horizontal(stage.id("scroll_across"), &scroll),
        widest,
    );
    let column = div().flex_1().min_w_0().h_full().child(bars);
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

#[cfg(test)]
mod tests {
    use bex_preview::{Bitmap, Cancel, Fail};
    use bex_ui::metrics;

    use super::*;

    /// Slides, all of one size.
    struct Slides(usize, (f32, f32));

    fn slides(count: usize, size: (f32, f32)) -> Arc<dyn PagedDoc> {
        Arc::new(Slides(count, size))
    }

    impl PagedDoc for Slides {
        fn page_count(&self) -> usize {
            self.0
        }

        fn page_size(&self, _: usize) -> (f32, f32) {
            self.1
        }

        fn render(&self, _: usize, _: (u16, u16), _: &Cancel) -> Result<Bitmap, Fail> {
            Err(Fail::Unsupported)
        }

        fn text(&self, _: usize, _: &Cancel) -> Result<String, Fail> {
            Ok(String::new())
        }

        fn byte_len(&self) -> usize {
            0
        }
    }

    #[test]
    fn slides_stand_above_the_bar_at_the_bottom() {
        let mut view = PagesView::default();
        let room = size(px(500.), px(300.));
        let doc = slides(3, (400., 200.));
        let height = view.lay_out(&doc, (400, 300), room, true, 1.);
        assert_eq!((height, view.widest), (px(300.), px(400.)));
        // In the middle of the space that each has for itself.
        assert_eq!(view.pages[1], (px(350.), px(200.)));
        assert_eq!(view.height, px(900.));
        // Larger than the space for it is wide: the bar needs room, and three slides fill three times what is left.
        let height = view.lay_out(&doc, (520, 390), room, true, 1.);
        let left = px(300.) - metrics::SCROLLBAR_LANE;
        assert_eq!((height, view.widest), (left, px(520.)));
        assert_eq!(view.height, left * 3.);
        assert_eq!(view.pages[2], (left * 2. + px(12.), px(260.)));
    }

    #[test]
    fn a_slide_of_another_shape_stands_where_a_fresh_one_would() {
        let mut view = PagesView::default();
        let room = size(px(500.), px(300.));
        let (wide, high) = (slides(3, (400., 200.)), slides(3, (400., 300.)));
        let px_box = (400, 300);
        view.lay_out(&high, px_box, room, true, 1.);
        // At the second slide, as after a key.
        view.scroll
            .set_offset(point(px(0.), PADDING - view.pages[1].0));
        view.current = 1;
        view.lay_out(&wide, px_box, room, true, 1.);
        assert_eq!(view.scroll.offset().y, px(-300.));
        view.lay_out(&high, px_box, room, true, 1.);
        assert_eq!(view.scroll.offset().y, PADDING - view.pages[1].0);
        // Saved again without its last two slides.
        view.current = 2;
        view.lay_out(&slides(1, (400., 200.)), px_box, room, true, 1.);
        assert_eq!(view.scroll.offset().y, px(0.));
        view.lay_out(&slides(0, (400., 200.)), px_box, room, true, 1.);
    }

    #[test]
    fn another_document_with_as_many_pages_is_laid_out_anew() {
        let mut view = PagesView::default();
        let room = size(px(500.), px(300.));
        let mut lay_out = |doc: &Arc<dyn PagedDoc>, at: Option<gpui::Point<Pixels>>| {
            if let Some(at) = at {
                view.scroll.set_offset(at);
            }
            view.lay_out(doc, (400, 1600), room, false, 1.);
            (view.pages[1], view.scroll.offset())
        };
        // What was kept of a closed document.
        let kept = slides(3, (300., 400.));
        let high = fit((300., 400.), (400, 1600)).1;
        let second = |high: f32| (PADDING + px(high) + GAP, px(high));
        assert_eq!(lay_out(&kept, None).0, second(high.into()));
        // The same one, open again: it stays where it was scrolled to.
        let at = point(px(-20.), px(-100.));
        let same = slides(3, (300., 400.));
        assert_eq!(lay_out(&same, Some(at)), (second(high.into()), at));
        // The file is another one, of the same name, size and date.
        let other = slides(3, (400., 200.));
        let (page, offset) = lay_out(&other, None);
        assert_eq!((page, offset.y), (second(200.), at.y));
    }
}
