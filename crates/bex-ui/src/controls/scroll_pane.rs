use gpui::{
    AnyElement, App, IntoElement, ParentElement as _, Pixels, RenderOnce, Size, Styled as _,
    Window, container_query, div, prelude::FluentBuilder as _, px, size,
};

use super::Scrollbar;
use crate::metrics;

/// Content that scrolls both ways, with a bar along the right edge and one along the bottom.
///
/// The bar at the right lies over the content, which keeps its lane free: that is [`metrics::LIST_MARGIN_END`] in a list.
/// The one at the bottom is there only while the content is wider than the pane. It then has a strip of its own under the
/// rows, as in File Explorer, so that nothing is drawn over the last one.
///
/// ```
/// use bex_ui::{ColumnHeader, ScrollPane, Scrollbar, metrics};
/// use gpui::{
///     IntoElement, ListHorizontalSizingBehavior, ParentElement as _, Styled as _, UniformListScrollHandle, div,
///     uniform_list,
/// };
///
/// fn rows(header: &ColumnHeader, handle: &UniformListScrollHandle) -> impl IntoElement {
///     let list = uniform_list("files.rows", 100, |rows, _, _| rows.map(|_| div()).collect())
///         .size_full()
///         .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
///         .track_scroll(handle);
///     let base = handle.0.borrow().base_handle.clone();
///     ScrollPane::new(list, Scrollbar::for_list("files.scroll", handle))
///         .across(Scrollbar::horizontal("files.scroll.across", &base), header.list_width())
/// }
/// ```
///
/// It fills its parent. The content has to fill the pane: `.size_full()`.
#[derive(IntoElement)]
pub struct ScrollPane {
    content: AnyElement,
    down: Scrollbar,
    across: Option<(Scrollbar, Pixels)>,
}

impl ScrollPane {
    /// `content` and the bar at its right edge.
    pub fn new(content: impl IntoElement, down: Scrollbar) -> Self {
        Self {
            content: content.into_any_element(),
            down: down.alone(),
            across: None,
        }
    }

    /// The bar at the bottom, for content that needs to be `width` wide: [`crate::ColumnHeader::list_width`].
    pub fn across(mut self, bar: Scrollbar, width: Pixels) -> Self {
        self.across = Some((bar.alone(), width));
        self
    }

    /// What a pane as large as `room` leaves for content that needs to be `width` wide, for content that has to know it
    /// before it is laid out: less high than the pane if the bar at the bottom is there.
    pub fn view(room: Size<Pixels>, width: Pixels) -> Size<Pixels> {
        // At 125 or 150% a pane can be a part of a pixel narrower than what fits it.
        let strip = if width >= room.width + px(1.) {
            metrics::SCROLLBAR_LANE
        } else {
            px(0.)
        };
        size(room.width, (room.height - strip).max(px(0.)))
    }
}

impl RenderOnce for ScrollPane {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // The strip takes room from the rows, so whether it is there has to be known before they are laid out.
        container_query(move |room, _, _| {
            let across = self
                .across
                .filter(|(_, width)| Self::view(room, *width) != room);
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(self.content)
                        .child(self.down),
                )
                .when_some(across, |pane, (bar, _)| {
                    pane.child(
                        div()
                            .relative()
                            .flex_none()
                            .h(metrics::SCROLLBAR_LANE)
                            // The corner belongs to neither.
                            .mr(metrics::SCROLLBAR_LANE)
                            .child(bar),
                    )
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, ListHorizontalSizingBehavior, Render, TestAppContext, UniformListScrollHandle,
        VisualTestContext, size, uniform_list,
    };

    use super::*;
    use crate::{Theme, ThemeChoice};

    struct Host {
        rows: UniformListScrollHandle,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let list = uniform_list("rows", 100, |rows, _, _| {
                rows.map(|_| div().h(px(28.)).w_full().min_w(px(500.)))
                    .collect()
            })
            .size_full()
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .track_scroll(&self.rows);
            let base = self.rows.0.borrow().base_handle.clone();
            div().size_full().child(
                ScrollPane::new(list, Scrollbar::for_list("down", &self.rows))
                    .across(Scrollbar::horizontal("across", &base), px(500.)),
            )
        }
    }

    /// Every size is right in the first frame that has it: nothing asks for a second one.
    #[gpui::test]
    fn both_bars_fit_in_the_first_frame(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let rows = UniformListScrollHandle::new();
        let window = cx.add_window({
            let rows = rows.clone();
            |_, _| Host { rows }
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for (width, strip) in [(300., true), (800., false), (300., true), (500., false)] {
            cx.simulate_resize(size(px(width), px(200.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let down = cx.debug_bounds("down").expect("the bar at the right");
            let base = rows.0.borrow().base_handle.clone();
            assert_eq!(down.right(), px(width));
            assert_eq!(down.bottom(), px(if strip { 184. } else { 200. }));
            assert_eq!(base.bounds().bottom(), down.bottom(), "the rows end there");
            match cx.debug_bounds("across") {
                Some(across) => {
                    assert!(strip, "nothing to scroll at {width}");
                    assert_eq!(across.top(), down.bottom());
                    assert_eq!((across.left(), across.right()), (px(0.), down.left()));
                }
                None => assert!(!strip, "no bar at {width}"),
            }
        }
    }
}
