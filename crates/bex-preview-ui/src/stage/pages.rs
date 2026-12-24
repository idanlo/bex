//! Documents and slides: a column of pages, of which only the visible ones are drawn.

use std::{ops::Range, sync::Arc};

use bex_preview::{PagedDoc, api::fit, pipeline::Preview};
use bex_ui::{ActiveTheme as _, Scrollbar, TypeExt as _};
use gpui::{
    AnyElement, Bounds, Context, Corners, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    canvas, div, point, prelude::FluentBuilder as _, px, size, white,
};

use super::{PADDING, Stage, device};
use crate::previews::Place;

/// Lines of text longer than this are hard to follow: a page in Quick Look is not wider.
const WIDEST_PAGE: Pixels = px(760.);
const GAP: Pixels = px(12.);

#[derive(Default)]
pub(super) struct PagesView {
    pub scroll: ScrollHandle,
    pub count: usize,
    pub current: usize,
    /// Wider than high.
    pub slides: bool,
    /// Where each page starts, and at the end where the last one ends.
    tops: Vec<Pixels>,
    /// What `tops` was made for.
    laid_out: (usize, (u16, u16)),
}

impl PagesView {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn turn(&mut self, by: isize) {
        let to = self
            .current
            .saturating_add_signed(by)
            .min(self.count.saturating_sub(1));
        let view = self.scroll.bounds().size.height;
        if let (Some(top), Some(end)) = (self.tops.get(to), self.tops.get(to + 1)) {
            let height = *end - *top - GAP;
            // A slide that is lower than the space stands in the middle.
            let above = ((view - height) / 2.)
                .max(px(0.))
                .min(PADDING.max((view - height) / 2.));
            let y = (*top - above).clamp(px(0.), self.scroll.max_offset().y.max(px(0.)));
            self.scroll.set_offset(point(self.scroll.offset().x, -y));
            self.current = to;
        }
    }

    fn visible(&self, view: Pixels) -> Range<usize> {
        let from = -self.scroll.offset().y;
        let first = self
            .tops
            .partition_point(|top| *top <= from)
            .saturating_sub(1);
        let end = self.tops.partition_point(|top| *top < from + view);
        first.min(self.count.saturating_sub(1))..end.clamp(1.min(self.count), self.count)
    }

    /// The page that has the most of the screen.
    fn most_visible(&self, visible: Range<usize>, view: Pixels) -> usize {
        let from = -self.scroll.offset().y;
        let share = |page: &usize| {
            let (top, end) = (self.tops[*page], self.tops[*page + 1] - GAP);
            let seen = end.min(from + view) - top.max(from);
            // Of a page that is all there, all of it counts, however low it is.
            (seen / (end - top).max(px(1.)) * 1000.).max((seen / view.max(px(1.))) * 1000.) as i32
        };
        let first = visible.start;
        visible
            .max_by_key(|page| (share(page), std::cmp::Reverse(*page)))
            .unwrap_or(first)
    }
}

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn PagedDoc>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let scale = window.scale_factor();
    let zoom = stage.zoom_now(cx);
    let count = doc.page_count();
    let space = stage.previews.read(cx).box_of(stage.place);
    // The first page is drawn for the box of a picture. If that is as wide as the column all pages can have it, and
    // otherwise the pages of a letter would be too small to read.
    let widest = match stage.place {
        Place::Pane => space.0,
        Place::QuickLook => space.0.min(device(WIDEST_PAGE, scale)),
    };
    let first = fit(doc.page_size(0), space);
    let landscape = doc.page_size(0).0 > doc.page_size(0).1;
    let px_box = if first.0 >= widest || landscape {
        space
    } else {
        (widest, widest.saturating_mul(4))
    };
    let larger = |side: u16| (f32::from(side) * zoom).min(8_000.) as u16;
    let px_box = (larger(px_box.0), larger(px_box.1));

    let view = &mut stage.pages;
    if view.laid_out != (count, px_box) {
        let before = view
            .tops
            .get(view.current)
            .copied()
            .map(|top| -view.scroll.offset().y - top);
        view.count = count;
        view.laid_out = (count, px_box);
        view.tops.clear();
        let mut top = PADDING;
        for page in 0..count {
            view.tops.push(top);
            top += px(f32::from(fit(doc.page_size(page), px_box).1) / scale) + GAP;
        }
        view.tops.push(top);
        // The page that was read stays when the size changes. The zoom has moved the position already.
        if let Some(before) = before
            && zoom == 1.
        {
            let y = view.tops.get(view.current).copied().unwrap_or_default() + before;
            view.scroll.set_offset(point(px(0.), -y));
        }
    }
    if count == 0 {
        return div().into_any_element();
    }
    let height = stage.area.bounds().size.height.max(px(1.));
    // Not measured yet: about what the box says.
    let height = if height <= px(1.) {
        px(f32::from(space.1) / scale)
    } else {
        height
    };
    let visible = view.visible(height);
    view.slides = landscape;
    view.current = view.most_visible(visible.clone(), height);
    let tops: Vec<Pixels> = visible.clone().map(|page| view.tops[page]).collect();
    let end = view.tops.last().copied().unwrap_or_default() - GAP + PADDING;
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
                    (
                        pages.page(page).map(|p| p.image.image.clone()),
                        pages.is_broken(page),
                    )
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
    let pages = visible
        .clone()
        .zip(tops)
        .zip(pictures)
        .map(|((page, top), (picture, broken))| {
            let (w, h) = fit(doc.page_size(page), px_box);
            let on_screen = size(px(f32::from(w) / scale), px(f32::from(h) / scale));
            div()
                .absolute()
                .top(top + shift)
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w(on_screen.width)
                        .h(on_screen.height)
                        // Paper is white in the dark theme too, also before it is printed on.
                        .bg(white())
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    let at = Bounds {
                                        origin: window.pixel_snap_point(bounds.origin),
                                        size: on_screen,
                                    };
                                    if let Some(picture) = &picture {
                                        window
                                            .paint_image(
                                                at,
                                                at,
                                                Corners::default(),
                                                picture.clone(),
                                                0,
                                                false,
                                            )
                                            .ok();
                                    }
                                    window.paint_quad(gpui::outline(
                                        at,
                                        edge,
                                        gpui::BorderStyle::Solid,
                                    ));
                                },
                            )
                            .size_full(),
                        )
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
                        }),
                )
        });
    div()
        .size_full()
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
        })
        .into_any_element()
}

/// The titles of the pages: "Page 3 of 12, Budget". The text of a page is read from the file, which takes too long here.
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
