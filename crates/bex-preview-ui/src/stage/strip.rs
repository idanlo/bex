//! The small slides or pages at the side of Quick Look.

use std::{collections::HashMap, sync::Arc};

use bex_preview::{Cancel, PagedDoc, api::fit, pipeline::Preview};
use bex_ui::{ActiveTheme as _, ControlExt as _, Scrollbar, TypeExt as _, metrics};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Corners, IntoElement, ParentElement as _,
    Pixels, RenderImage, Role, ScrollStrategy, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window, canvas, div, prelude::FluentBuilder as _, px, size,
    uniform_list, white,
};

use super::Stage;
use crate::previews::Pic;

/// The whole strip.
pub(super) const WIDTH: Pixels = px(164.);
/// The space for a small slide, and for a page that is higher than wide.
const SLIDE: gpui::Size<Pixels> = size(px(120.), px(67.));
const PAGE: gpui::Size<Pixels> = size(px(120.), px(130.));
/// Around each of them.
const AROUND: Pixels = px(5.);
/// More than fit on a screen, and little enough to forget: 100 of them are 6 MB at 150 %.
const KEPT: usize = 100;

#[derive(Default)]
pub(super) struct Strip {
    scroll: UniformListScrollHandle,
    pictures: HashMap<usize, Option<Arc<RenderImage>>>,
    /// The slide that was in view last.
    current: Option<usize>,
    /// The rows on the screen, for the task that draws them.
    wanted: std::ops::Range<usize>,
    drawing: Option<Drawing>,
}

/// Dropping it stops the work.
struct Drawing {
    cancel: Cancel,
    _task: Task<()>,
}

impl Drop for Drawing {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// The space for each page. All have the same, by the first page, because the rows of a long list are equally high.
fn space_for(doc: &dyn PagedDoc) -> gpui::Size<Pixels> {
    let (wide, high) = doc.page_size(0);
    if wide > high { SLIDE } else { PAGE }
}

impl Strip {
    pub fn reset(&mut self, cx: &mut App) {
        for picture in std::mem::take(&mut self.pictures).into_values().flatten() {
            cx.drop_image(picture, None);
        }
        *self = Self::default();
    }

    fn next(&self) -> Option<usize> {
        self.wanted
            .clone()
            .find(|page| !self.pictures.contains_key(page))
    }
}

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn PagedDoc>,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let count = doc.page_count();
    let current = stage.pages.current;
    let strip = &mut stage.pages.strip;
    if strip.current != Some(current) {
        strip.current = Some(current);
        strip
            .scroll
            .scroll_to_item(current, ScrollStrategy::Nearest);
    }
    let scale = window.scale_factor();
    let this = cx.entity().downgrade();
    let list = uniform_list(stage.id("slides"), count, move |rows, _, cx| {
        let Some(this) = this.upgrade() else {
            return Vec::new();
        };
        this.update(cx, |stage, cx| {
            stage.pages.strip.wanted = rows.clone();
            draw(stage, doc.clone(), scale, cx);
            rows.map(|page| slide(stage, page, doc.as_ref(), cx))
                .collect()
        })
    })
    .track_scroll(&stage.pages.strip.scroll)
    .size_full()
    .py(px(7.));
    div()
        .flex_none()
        .w(WIDTH)
        .h_full()
        .relative()
        .child(list)
        .child(Scrollbar::for_list(
            stage.id("slides.scroll"),
            &stage.pages.strip.scroll,
        ))
        .into_any_element()
}

/// Draws the ones that are missing, one after the other and never on this thread.
fn draw(stage: &mut Stage, doc: Arc<dyn PagedDoc>, scale: f32, cx: &mut Context<Stage>) {
    // The document is not open again yet, and pages that can't be drawn now would stay empty.
    let view = stage.previews.read(cx).view();
    if matches!(view.preview, Some(Preview::Pages(pages)) if pages.is_remembered()) {
        return;
    }
    let strip = &mut stage.pages.strip;
    if strip.drawing.is_some() || strip.next().is_none() {
        return;
    }
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let space = space_for(doc.as_ref());
    let px_box = (
        super::device(space.width, scale),
        super::device(space.height, scale),
    );
    let task = cx.spawn(async move |this, cx| {
        loop {
            let next = this.update(cx, |stage, _| stage.pages.strip.next());
            let Ok(Some(page)) = next else { break };
            let (doc, cancel) = (doc.clone(), cancel.clone());
            let drawn = cx.background_spawn(async move { doc.render(page, px_box, &cancel).ok() });
            let drawn = drawn.await;
            let taken = this.update(cx, |stage, cx| {
                let strip = &mut stage.pages.strip;
                let picture = drawn.map(|bitmap| Pic::new(bitmap).image);
                strip.pictures.insert(page, picture);
                while strip.pictures.len() > KEPT {
                    let middle = strip.wanted.start;
                    let far = strip
                        .pictures
                        .keys()
                        .copied()
                        .max_by_key(|page| page.abs_diff(middle));
                    let Some(far) = far else { break };
                    if let Some(Some(picture)) = strip.pictures.remove(&far) {
                        cx.drop_image(picture, None);
                    }
                }
                cx.notify();
            });
            if taken.is_err() {
                return;
            }
        }
        this.update(cx, |stage, _| stage.pages.strip.drawing = None)
            .ok();
    });
    strip.drawing = Some(Drawing {
        cancel: stop,
        _task: task,
    });
}

fn slide(stage: &Stage, page: usize, doc: &dyn PagedDoc, cx: &mut Context<Stage>) -> AnyElement {
    let theme = cx.theme();
    let on = stage.pages.current == page;
    let picture = stage.pages.strip.pictures.get(&page).cloned().flatten();
    let space = space_for(doc);
    let whole = (
        space.width.as_f32() as u16 * 10,
        space.height.as_f32() as u16 * 10,
    );
    let (w, h) = fit(doc.page_size(page), whole);
    let on_screen = size(px(f32::from(w) / 10.), px(f32::from(h) / 10.));
    let (mark, edge) = (
        theme.colors.accent_fill_color_default,
        theme.colors.card_stroke_color_default,
    );
    let what = if stage.pages.slides { "Slide" } else { "Page" };
    let name = match doc.label(page) {
        Some(label) => format!("{what} {}, {label}", page + 1),
        None => format!("{what} {}", page + 1),
    };
    // The same for all rows, so that the pages stand below each other.
    let digits = px(match doc.page_count() {
        0..100 => 18.,
        100..1000 => 24.,
        _ => 30.,
    });
    let drawn = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = window.pixel_snap_bounds(bounds);
            if let Some(picture) = &picture {
                window
                    .paint_image(at, at, Corners::default(), picture.clone(), 0, false)
                    .ok();
            }
            window.paint_quad(gpui::outline(at, edge, gpui::BorderStyle::Solid));
            if on {
                // 2 px, with 1 px between it and the slide.
                let around: Bounds<Pixels> = at.dilate(px(3.));
                window.paint_quad(
                    gpui::outline(around, mark, gpui::BorderStyle::Solid)
                        .border_widths(px(2.))
                        .corner_radii(px(2.)),
                );
            }
        },
    );
    let slide = div()
        .h(space.height + AROUND * 2.)
        .w_full()
        .pl(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .type_list(&theme.fonts)
        .tabular_digits()
        .text_color(match on {
            true => theme.colors.text_fill_color_primary,
            false => theme.colors.text_fill_color_secondary,
        })
        .child(
            div()
                .flex_none()
                .w(digits)
                .text_right()
                .whitespace_nowrap()
                .child((page + 1).to_string()),
        )
        .child(
            div()
                .flex_none()
                .w(space.width)
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(on_screen.width)
                        .h(on_screen.height)
                        .bg(white())
                        .child(drawn.size_full()),
                ),
        )
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .control(stage.id(&format!("slide:{page}")), Role::ListItem, name)
        .aria_selected(on);
    slide
        .when(!on, |slide| {
            slide.on_click(cx.listener(move |stage, _, _, cx| {
                stage.pages.go_to(page);
                cx.notify();
            }))
        })
        .into_any_element()
}
