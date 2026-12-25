//! The small slides or pages at the side of Quick Look.

use std::{
    collections::HashMap,
    num::NonZero,
    sync::{Arc, Weak},
    time::Duration,
};

use bex_preview::{Cancel, PagedDoc, api::fit, pipeline::Preview};
use bex_ui::{ActiveTheme as _, ControlExt as _, Scrollbar, TypeExt as _, metrics};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Corners, IntoElement, ParentElement as _,
    Pixels, RenderImage, Role, ScrollStrategy, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, UniformListScrollHandle, Window, canvas, div, prelude::FluentBuilder as _,
    px, size, uniform_list, white,
};

use super::{Stage, pages::is_of};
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
/// Slides drawn at the same time, on a PC with enough processors. Nothing but one after the other for the pages of a PDF:
/// its engine draws one at a time anyway, and the large page would have to queue for it.
const AT_ONCE: usize = 3;
/// The large slide comes first, but one that takes for ever does not hold up the rest.
const PATIENCE: Duration = Duration::from_millis(700);

#[derive(Default)]
pub(super) struct Strip {
    scroll: UniformListScrollHandle,
    pictures: HashMap<usize, Option<Arc<RenderImage>>>,
    /// The slide that was in view last.
    current: Option<usize>,
    /// The rows on the screen, for the task that draws them.
    wanted: std::ops::Range<usize>,
    drawing: HashMap<usize, Drawing>,
    waiting: Waiting,
    /// The document that the three above are for: the file that is shown may be saved again.
    drawn_from: Option<Weak<dyn PagedDoc>>,
}

/// What to do about the slides that are missing.
#[derive(Debug, PartialEq)]
enum Next {
    Draw,
    /// Not yet: the large one comes first. Whoever hears this sees to it that it is told when that one is there.
    Wait,
    /// The same, and that has been seen to.
    WaitOn,
}

/// For the large slide.
#[derive(Default)]
enum Waiting {
    #[default]
    No,
    Until {
        _late: Task<()>,
        _told: Subscription,
    },
    /// It took too long.
    Over,
}

impl Waiting {
    fn next(&self, large_is_there: bool) -> Next {
        match self {
            _ if large_is_there => Next::Draw,
            Waiting::Over => Next::Draw,
            Waiting::Until { .. } => Next::WaitOn,
            Waiting::No => Next::Wait,
        }
    }
}

/// The large slide, and what there is of it.
struct Large {
    /// It is a slide. The pages of other documents need not come as large as they are shown, so they are not waited for.
    is_slide: bool,
    broken: bool,
    /// The size of its picture.
    picture: Option<(u32, u32)>,
    /// Its size in points.
    page: (f32, f32),
    /// The box it is shown in.
    space: (u16, u16),
}

impl Large {
    /// Whether it is there, or will never be.
    fn is_there(&self) -> bool {
        let is_large = |picture| is_large(picture, self.page, self.space);
        !self.is_slide || self.broken || self.picture.is_some_and(is_large)
    }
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
        self.forget(cx);
        *self = Self::default();
    }

    /// Drops the pictures, and stops what is being drawn. It stays where it is scrolled to.
    fn forget(&mut self, cx: &mut App) {
        for picture in std::mem::take(&mut self.pictures).into_values().flatten() {
            cx.drop_image(picture, None);
        }
        self.drawing.clear();
        self.waiting = Waiting::No;
        self.drawn_from = None;
    }

    /// Everything from here on is for this document. Slides of the one before must not stand beside its own.
    fn draw_from(&mut self, doc: &Arc<dyn PagedDoc>, cx: &mut App) {
        if !is_of(&self.drawn_from, doc) {
            self.forget(cx);
            self.drawn_from = Some(Arc::downgrade(doc));
        }
    }

    /// The next one to draw: of those on the screen the first that is missing.
    fn next(&self, most: usize) -> Option<usize> {
        if self.drawing.len() >= most {
            return None;
        }
        self.wanted
            .clone()
            .find(|page| !self.pictures.contains_key(page) && !self.drawing.contains_key(page))
    }
}

/// How many are drawn at the same time. One processor is left for the window.
fn at_once(slides: bool) -> usize {
    let processors = std::thread::available_parallelism().map_or(1, NonZero::get);
    match slides {
        true => processors.saturating_sub(1).clamp(1, AT_ONCE),
        false => 1,
    }
}

/// Whether a picture of a page is as large as the page is shown. The one from the pane is not, and stands there until
/// the page has been drawn for Quick Look.
fn is_large(picture: (u32, u32), page: (f32, f32), space: (u16, u16)) -> bool {
    let (width, _) = fit(page, space);
    // Whoever draws may round in another way.
    picture.0 + 2 >= u32::from(width)
}

fn large_is_there(stage: &Stage, doc: &dyn PagedDoc, scale: f32, cx: &App) -> bool {
    let previews = stage.previews.read(cx);
    let Some(Preview::Pages(pages)) = previews.view().preview else {
        return true;
    };
    let current = stage.pages.current;
    let mut space = previews.box_of(stage.place);
    space.0 = space.0.saturating_sub(super::device(WIDTH, scale)).max(16);
    // Zoomed out it is drawn smaller.
    let zoom = stage.zoom_now(cx);
    let zoomed = |side: u16| (f32::from(side) * zoom).min(8_000.) as u16;
    let large = Large {
        is_slide: stage.pages.slides,
        broken: pages.is_broken(current),
        picture: pages.page(current).map(|page| page.size),
        page: doc.page_size(current),
        space: (zoomed(space.0), zoomed(space.1)),
    };
    large.is_there()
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

/// Draws the ones that are missing, a few at a time, after the large slide and never on this thread.
fn draw(stage: &mut Stage, doc: Arc<dyn PagedDoc>, scale: f32, cx: &mut Context<Stage>) {
    // The document is not open again yet, and pages that can't be drawn now would stay empty.
    let view = stage.previews.read(cx).view();
    if matches!(view.preview, Some(Preview::Pages(pages)) if pages.is_remembered()) {
        return;
    }
    stage.pages.strip.draw_from(&doc, cx);
    let most = at_once(stage.pages.slides);
    if stage.pages.strip.next(most).is_none() {
        return;
    }
    let there = large_is_there(stage, doc.as_ref(), scale, cx);
    let previews = stage.previews.clone();
    let strip = &mut stage.pages.strip;
    match strip.waiting.next(there) {
        Next::Draw if there => strip.waiting = Waiting::No,
        Next::Draw => {}
        Next::WaitOn => return,
        Next::Wait => {
            // As soon as the slide has come, and not only with the frame that shows it.
            let told = cx.observe(&previews, move |stage, _, cx| {
                draw(stage, doc.clone(), scale, cx);
            });
            let late = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                this.update(cx, |stage, cx| {
                    stage.pages.strip.waiting = Waiting::Over;
                    cx.notify();
                })
                .ok();
            });
            strip.waiting = Waiting::Until {
                _late: late,
                _told: told,
            };
            return;
        }
    }
    let space = space_for(doc.as_ref());
    let px_box = (
        super::device(space.width, scale),
        super::device(space.height, scale),
    );
    while let Some(page) = strip.next(most) {
        let cancel = Cancel::new();
        let (doc, stop) = (doc.clone(), cancel.clone());
        let task = cx.spawn(async move |this, cx| {
            let drawn = {
                let doc = doc.clone();
                cx.background_spawn(async move { doc.render(page, px_box, &stop).ok() })
            };
            let drawn = drawn.await;
            this.update(cx, |stage, cx| {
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
                // The work is done, and this task ends here: dropping it stops nothing.
                strip.drawing.remove(&page);
                // At once, and not with the next frame: that can be a while.
                draw(stage, doc, scale, cx);
                cx.notify();
            })
            .ok();
        });
        let drawing = Drawing {
            cancel,
            _task: task,
        };
        strip.drawing.insert(page, drawing);
    }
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

#[cfg(test)]
mod tests {
    use bex_preview::{Bitmap, Fail};

    use super::*;

    impl Strip {
        fn begin(&mut self, page: usize) {
            let drawing = Drawing {
                cancel: Cancel::new(),
                _task: Task::ready(()),
            };
            self.drawing.insert(page, drawing);
        }
    }

    #[test]
    fn those_on_the_screen_come_first_and_a_few_at_a_time() {
        let mut strip = Strip {
            wanted: 0..5,
            ..Strip::default()
        };
        for page in 0..3 {
            assert_eq!(strip.next(3), Some(page));
            strip.begin(page);
        }
        assert_eq!(strip.next(3), None, "three are enough");
        // Scrolled on: the ones that were passed are not drawn before those that can be seen now.
        strip.wanted = 20..24;
        strip.drawing.remove(&1);
        strip.pictures.insert(1, None);
        assert_eq!(strip.next(3), Some(20));
        strip.begin(20);
        strip.drawing.clear();
        strip.pictures.insert(20, None);
        // One that can't be drawn isn't tried again.
        assert_eq!(strip.next(3), Some(21));
        strip.wanted = 0..2;
        assert_eq!(strip.next(3), Some(0));
        strip.pictures.insert(0, None);
        assert_eq!(strip.next(3), None);
    }

    struct Deck;

    impl PagedDoc for Deck {
        fn page_count(&self) -> usize {
            3
        }

        fn page_size(&self, _: usize) -> (f32, f32) {
            (960., 540.)
        }

        fn render(&self, _: usize, _: (u16, u16), _: &Cancel) -> Result<Bitmap, Fail> {
            Err(Fail::Unsupported)
        }

        fn text(&self, _: usize, _: &Cancel) -> Result<String, Fail> {
            Err(Fail::Unsupported)
        }

        fn byte_len(&self) -> usize {
            0
        }
    }

    #[gpui::test]
    fn no_small_slide_of_a_deck_that_was_replaced_stays(cx: &mut gpui::TestAppContext) {
        let (old, new): (Arc<dyn PagedDoc>, Arc<dyn PagedDoc>) = (Arc::new(Deck), Arc::new(Deck));
        let mut strip = Strip {
            wanted: 0..3,
            current: Some(1),
            ..Strip::default()
        };
        cx.update(|cx| {
            strip.draw_from(&old, cx);
            strip.pictures.insert(0, None);
            strip.begin(1);
            strip.waiting = Waiting::Over;
            let under_way = strip.drawing[&1].cancel.clone();
            // The same one, with every frame.
            strip.draw_from(&old, cx);
            assert_eq!(strip.next(3), Some(2));
            assert!(!under_way.is_cancelled());
            // Saved again: all of them are missing, and one of the old deck that is still being drawn never arrives.
            strip.draw_from(&new, cx);
            assert_eq!(strip.next(3), Some(0));
            assert!(under_way.is_cancelled() && strip.drawing.is_empty());
            // Its large slide comes first again, and the strip stays where it was.
            assert_eq!(strip.waiting.next(false), Next::Wait);
            assert_eq!(strip.current, Some(1));
        });
    }

    #[test]
    fn the_large_slide_comes_before_the_small_ones() {
        let missing = Large {
            is_slide: true,
            broken: false,
            picture: None,
            page: (960., 540.),
            space: (800, 500),
        };
        let until = || Waiting::Until {
            _late: Task::ready(()),
            _told: Subscription::new(|| {}),
        };
        let next = |waiting: Waiting, large: &Large| waiting.next(large.is_there());
        assert_eq!(next(Waiting::No, &missing), Next::Wait);
        assert_eq!(next(until(), &missing), Next::WaitOn);
        // Too late: the rest goes on without it.
        assert_eq!(next(Waiting::Over, &missing), Next::Draw);
        // The one from the pane stands there, stretched.
        let small = Large {
            picture: Some((420, 236)),
            ..missing
        };
        assert_eq!(next(Waiting::No, &small), Next::Wait);
        let there = Large {
            picture: Some((800, 450)),
            ..missing
        };
        assert_eq!(next(until(), &there), Next::Draw);
        assert_eq!(next(Waiting::No, &there), Next::Draw);
        // Zoomed out to a half.
        let zoomed = Large {
            picture: Some((400, 225)),
            space: (400, 250),
            ..missing
        };
        assert_eq!(next(Waiting::No, &zoomed), Next::Draw);
        let broken = Large {
            broken: true,
            ..missing
        };
        assert_eq!(next(Waiting::No, &broken), Next::Draw);
        let page = Large {
            is_slide: false,
            ..missing
        };
        assert_eq!(next(Waiting::No, &page), Next::Draw);
    }

    #[test]
    fn the_large_slide_is_told_from_the_one_of_the_pane() {
        let (page, space) = ((960., 540.), (800, 500));
        assert!(is_large((800, 450), page, space));
        assert!(is_large((799, 450), page, space));
        assert!(!is_large((420, 236), page, space));
        // Zoomed in, or a page that is wider than the space for it.
        assert!(is_large((1600, 900), page, space));
    }

    #[test]
    fn pages_of_a_pdf_come_one_by_one() {
        assert_eq!(at_once(false), 1);
        assert!((1..=AT_ONCE).contains(&at_once(true)));
    }
}
