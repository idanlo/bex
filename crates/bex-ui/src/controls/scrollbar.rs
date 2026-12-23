use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    AccessibleAction, App, Bounds, DispatchPhase, EntityId, HitboxBehavior, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Orientation, ParentElement as _,
    Pixels, Point, RenderOnce, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, UniformListScrollHandle, Window, accesskit::ActionData, canvas, div, fill,
    point, prelude::FluentBuilder as _, px, size,
};

use crate::{
    ActiveTheme as _, ControlExt as _, Elevation, ElevationExt as _, TypeExt as _, metrics,
};

/// How long the button is held in the lane before the pages start to follow each other, and how fast they do.
const REPEAT_DELAY: Duration = Duration::from_millis(300);
const REPEAT: Duration = Duration::from_millis(60);

type DragLabel = Rc<dyn Fn(&mut App) -> Option<SharedString>>;

/// The scroll bar of a list, a tree or a page. It is there whenever there is something to scroll: in a folder of 40,000
/// files the position is information.
///
/// Put it over the end of the pane that scrolls, after the content, inside a parent that is `.relative()`:
///
/// ```
/// use bex_ui::Scrollbar;
/// use gpui::{
///     InteractiveElement as _, IntoElement, ParentElement as _, ScrollHandle, StatefulInteractiveElement as _,
///     Styled as _, div,
/// };
///
/// fn page(handle: &ScrollHandle, content: impl IntoElement) -> impl IntoElement {
///     div()
///         .relative()
///         .size_full()
///         .child(div().id("page").size_full().overflow_y_scroll().track_scroll(handle).child(content))
///         .child(Scrollbar::vertical("page.scrollbar", handle))
/// }
/// ```
///
/// Dragging the thumb follows the pointer. A click beside it goes one page towards the pointer and goes on while the
/// button is held; with Shift the thumb jumps to the pointer. All of the lane, [`metrics::SCROLLBAR_LANE`] wide, takes
/// the pointer, so keep content out of it. The keyboard scrolls the list itself.
#[derive(IntoElement)]
pub struct Scrollbar {
    id: SharedString,
    handle: ScrollHandle,
    horizontal: bool,
    drag_label: Option<DragLabel>,
}

/// What the button that is down in the lane does.
#[derive(Default)]
enum Held {
    #[default]
    Nothing,
    /// The thumb follows the pointer, which is this far from the thumb's start.
    Thumb(Pixels),
    /// Pages go by until the thumb is under the pointer.
    Pages { _repeat: Task<()> },
}

type State = Rc<RefCell<Held>>;

impl Scrollbar {
    /// The bar at the right edge, for an element with `.track_scroll(handle)`.
    pub fn vertical(id: impl Into<SharedString>, handle: &ScrollHandle) -> Self {
        Self {
            id: id.into(),
            handle: handle.clone(),
            horizontal: false,
            drag_label: None,
        }
    }

    /// The bar at the bottom edge.
    pub fn horizontal(id: impl Into<SharedString>, handle: &ScrollHandle) -> Self {
        Self {
            horizontal: true,
            ..Self::vertical(id, handle)
        }
    }

    /// The bar of a `uniform_list`, whose handle wraps the one it scrolls with.
    pub fn for_list(id: impl Into<SharedString>, handle: &UniformListScrollHandle) -> Self {
        let handle = handle.0.borrow().base_handle.clone();
        Self::vertical(id, &handle)
    }

    /// What a label beside the thumb says while it is dragged: the date or the first letter of the first row on the
    /// screen. It is asked once per frame, only during a drag. `None` shows nothing.
    pub fn drag_label(
        mut self,
        label: impl Fn(&mut App) -> Option<SharedString> + 'static,
    ) -> Self {
        self.drag_label = Some(Rc::new(label));
        self
    }
}

/// Where the thumb is, measured along the bar.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Thumb {
    start: Pixels,
    length: Pixels,
    /// How far it can move.
    travel: Pixels,
}

/// `lane` is the bar's length, `view` how much of the content is visible, `hidden` how much is not, and `scrolled` how
/// much of that is above or to the left.
fn thumb(lane: Pixels, view: Pixels, hidden: Pixels, scrolled: Pixels) -> Option<Thumb> {
    if hidden <= px(0.) || lane <= px(0.) || view <= px(0.) {
        return None;
    }
    let length = (lane * (view / (view + hidden)))
        .max(metrics::SCROLLBAR_THUMB_MIN)
        .min(lane);
    let travel = lane - length;
    Some(Thumb {
        start: travel * (scrolled / hidden).clamp(0., 1.),
        length,
        travel,
    })
}

/// The scroll handle along one axis.
#[derive(Clone)]
struct Axis {
    handle: ScrollHandle,
    horizontal: bool,
}

impl Axis {
    fn along(&self, point: Point<Pixels>) -> Pixels {
        if self.horizontal { point.x } else { point.y }
    }

    fn view(&self) -> Pixels {
        let size = self.handle.bounds().size;
        if self.horizontal {
            size.width
        } else {
            size.height
        }
    }

    fn hidden(&self) -> Pixels {
        self.along(self.handle.max_offset())
    }

    fn scrolled(&self) -> Pixels {
        -self.along(self.handle.offset())
    }

    fn scroll_to(&self, scrolled: Pixels) {
        let offset = self.handle.offset();
        // Whole pixels, as the wheel does it: rows between two pixels are blurred.
        let to = -scrolled.round().clamp(px(0.), self.hidden());
        self.handle.set_offset(if self.horizontal {
            point(to, offset.y)
        } else {
            point(offset.x, to)
        });
    }

    fn thumb(&self, lane: Pixels) -> Option<Thumb> {
        thumb(lane, self.view(), self.hidden(), self.scrolled())
    }

    /// Goes one page towards `target`, a place along the lane. Returns whether the thumb is still not there.
    fn page_towards(&self, target: Pixels, lane: Pixels) -> bool {
        let Some(thumb) = self.thumb(lane) else {
            return false;
        };
        let page = self.view();
        if target < thumb.start {
            self.scroll_to(self.scrolled() - page);
        } else if target > thumb.start + thumb.length {
            self.scroll_to(self.scrolled() + page);
        } else {
            return false;
        }
        true
    }
}

impl RenderOnce for Scrollbar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        // The view around the bar draws what scrolls, so it is the one to draw again.
        let view = window.current_view();
        let state: State = window
            .use_keyed_state(
                SharedString::from(format!("{}.held", self.id)),
                cx,
                |_, _| State::default(),
            )
            .read(cx)
            .clone();
        let axis = Axis {
            handle: self.handle,
            horizontal: self.horizontal,
        };
        let dragged = matches!(*state.borrow(), Held::Thumb(_));
        let label = self
            .drag_label
            .filter(|_| dragged)
            .and_then(|label| label(cx))
            .zip(axis.thumb(axis.view()));

        let progress = match axis.hidden() {
            hidden if hidden > px(0.) => f64::from(axis.scrolled() / hidden) * 100.,
            _ => 0.,
        };
        let lane = lane(axis.clone(), state, view, &theme.colors);
        div()
            .control(
                self.id,
                Role::ScrollBar,
                if self.horizontal {
                    "Horizontal scroll bar"
                } else {
                    "Vertical scroll bar"
                },
            )
            .aria_orientation(if self.horizontal {
                Orientation::Horizontal
            } else {
                Orientation::Vertical
            })
            .aria_numeric_value(progress)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .on_a11y_action(AccessibleAction::SetValue, {
                let axis = axis.clone();
                move |data, _, cx| {
                    if let Some(ActionData::NumericValue(value)) = data {
                        let part = (value / 100.).clamp(0., 1.) as f32;
                        axis.scroll_to(axis.hidden() * part);
                        cx.notify(view);
                    }
                }
            })
            .absolute()
            .map(|bar| {
                if self.horizontal {
                    bar.left_0().right_0().bottom_0().h(metrics::SCROLLBAR_LANE)
                } else {
                    bar.top_0().bottom_0().right_0().w(metrics::SCROLLBAR_LANE)
                }
            })
            .child(lane)
            .when_some(label, |bar, (text, thumb)| {
                bar.child(
                    div()
                        .absolute()
                        .right(metrics::SCROLLBAR_LANE + metrics::SPACE_XS)
                        .top(thumb.start + (thumb.length - px(28.)) / 2.)
                        .px(metrics::SPACE_S)
                        .py(px(5.))
                        .rounded(metrics::CONTROL_CORNER_RADIUS)
                        .bg(theme.colors.solid_background_fill_color_quarternary)
                        .border_1()
                        .border_color(theme.colors.surface_stroke_color_flyout)
                        .elevation(Elevation::Tooltip, &theme)
                        .type_list(&theme.fonts)
                        .text_color(theme.colors.text_fill_color_primary)
                        .whitespace_nowrap()
                        .child(text),
                )
            })
    }
}

/// Paints the thumb and listens to the pointer. It measures the scrolled element after this frame's layout; reading
/// the handle while rendering would be a frame behind every resize.
fn lane(
    axis: Axis,
    state: State,
    view: EntityId,
    colors: &crate::Colors,
) -> impl IntoElement + use<> {
    let color = colors.control_strong_fill_color_default;
    let measured = axis.clone();
    canvas(
        move |lane, window, _| {
            let length = if measured.horizontal {
                lane.size.width
            } else {
                lane.size.height
            };
            let thumb = measured.thumb(length)?;
            // The wheel goes through to the list.
            let hitbox = window.insert_hitbox(lane, HitboxBehavior::BlockMouseExceptScroll);
            Some((hitbox, thumb, length))
        },
        move |lane, prepared, window, _| {
            let Some((hitbox, thumb, length)) = prepared else {
                return;
            };
            window.paint_quad(
                fill(thumb_bounds(lane, thumb, axis.horizontal), color)
                    .corner_radii(metrics::SCROLLBAR_THUMB / 2.),
            );
            let start = axis.along(lane.origin);

            window.on_mouse_event({
                let (axis, state) = (axis.clone(), state.clone());
                move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    let at = axis.along(event.position) - start;
                    let on_thumb = (thumb.start..thumb.start + thumb.length).contains(&at);
                    let held = if on_thumb {
                        Held::Thumb(at - thumb.start)
                    } else if event.modifiers.shift {
                        drag_to(&axis, thumb, at - thumb.length / 2.);
                        Held::Thumb(thumb.length / 2.)
                    } else {
                        axis.page_towards(at, length);
                        Held::Pages {
                            _repeat: repeat_pages(axis.clone(), at, length, view, cx),
                        }
                    };
                    *state.borrow_mut() = held;
                    cx.notify(view);
                }
            });
            if matches!(*state.borrow(), Held::Nothing) {
                return;
            }
            // Listeners of the window: the thumb stays with the pointer when that leaves the lane.
            window.on_mouse_event({
                let (axis, state) = (axis.clone(), state.clone());
                move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if event.pressed_button != Some(MouseButton::Left) {
                        // The button came up outside the window.
                        *state.borrow_mut() = Held::Nothing;
                        cx.notify(view);
                        return;
                    }
                    if let Held::Thumb(grab) = *state.borrow() {
                        drag_to(&axis, thumb, axis.along(event.position) - start - grab);
                        cx.notify(view);
                    }
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    *state.borrow_mut() = Held::Nothing;
                    cx.notify(view);
                    cx.stop_propagation();
                }
            });
        },
    )
    .size_full()
}

fn drag_to(axis: &Axis, thumb: Thumb, start: Pixels) {
    if thumb.travel > px(0.) {
        axis.scroll_to(axis.hidden() * (start / thumb.travel).clamp(0., 1.));
    }
}

fn thumb_bounds(lane: Bounds<Pixels>, thumb: Thumb, horizontal: bool) -> Bounds<Pixels> {
    let across = metrics::SCROLLBAR_INSET + metrics::SCROLLBAR_THUMB;
    if horizontal {
        Bounds::new(
            point(lane.left() + thumb.start, lane.bottom() - across),
            size(thumb.length, metrics::SCROLLBAR_THUMB),
        )
    } else {
        Bounds::new(
            point(lane.right() - across, lane.top() + thumb.start),
            size(metrics::SCROLLBAR_THUMB, thumb.length),
        )
    }
}

/// Goes on page by page until the thumb is under the pointer. The task lives as long as the button is down.
fn repeat_pages(
    axis: Axis,
    target: Pixels,
    lane: Pixels,
    view: EntityId,
    cx: &mut App,
) -> Task<()> {
    cx.spawn(async move |cx| {
        let mut wait = REPEAT_DELAY;
        loop {
            cx.background_executor().timer(wait).await;
            wait = REPEAT;
            if !axis.page_towards(target, lane) {
                return;
            }
            cx.update(|cx| cx.notify(view));
        }
    })
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, InteractiveElement as _, Modifiers, Render, TestAppContext,
        TestBackgroundExecutorExt as _,
    };

    use super::*;
    use crate::{Theme, ThemeChoice};

    #[test]
    fn the_thumb_shows_how_much_and_where() {
        // A quarter of the content is visible, half of the rest is above.
        let half = thumb(px(400.), px(400.), px(1200.), px(600.));
        assert_eq!(
            half,
            Some(Thumb {
                start: px(150.),
                length: px(100.),
                travel: px(300.),
            })
        );
        // It never gets too short to hit, and it still reaches both ends.
        let long = thumb(px(400.), px(400.), px(1_000_000.), px(1_000_000.));
        assert_eq!(
            long.map(|thumb| thumb.length),
            Some(metrics::SCROLLBAR_THUMB_MIN)
        );
        assert_eq!(long.map(|thumb| thumb.start), Some(px(370.)));
        // Nothing to scroll, or no room yet: no bar.
        assert_eq!(thumb(px(400.), px(400.), px(0.), px(0.)), None);
        assert_eq!(thumb(px(0.), px(400.), px(10.), px(0.)), None);
    }

    struct Page {
        handle: ScrollHandle,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("page")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.handle)
                        .child(div().h(px(4000.)).w_full()),
                )
                .child(Scrollbar::vertical("page.scrollbar", &self.handle))
        }
    }

    #[gpui::test]
    fn the_pointer_scrolls(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let handle = ScrollHandle::new();
        let window = cx.add_window({
            let handle = handle.clone();
            |_, _| Page { handle }
        });
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(400.), px(400.)));
        cx.run_until_parked();
        let none = Modifiers::none();
        let lane = |y: f32| point(px(393.), px(y));

        // The thumb is 40 px long. Dragging it to the end shows the end.
        cx.simulate_mouse_down(lane(10.), MouseButton::Left, none);
        cx.simulate_mouse_move(lane(190.), MouseButton::Left, none);
        assert_eq!(handle.offset().y, px(-1800.));
        // Off the lane it still follows.
        cx.simulate_mouse_move(point(px(100.), px(900.)), MouseButton::Left, none);
        assert_eq!(handle.offset().y, px(-3600.));
        cx.simulate_mouse_up(lane(390.), MouseButton::Left, none);
        cx.simulate_mouse_move(lane(100.), None, none);
        assert_eq!(handle.offset().y, px(-3600.));

        // A click beside the thumb is one page, and only one.
        cx.simulate_mouse_down(lane(10.), MouseButton::Left, none);
        assert_eq!(handle.offset().y, px(-3200.));
        cx.simulate_mouse_up(lane(10.), MouseButton::Left, none);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(handle.offset().y, px(-3200.));

        // Held, it goes on to the pointer and stops there.
        cx.simulate_mouse_down(lane(100.), MouseButton::Left, none);
        for _ in 0..40 {
            cx.executor().advance_clock(REPEAT_DELAY);
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(lane(100.), MouseButton::Left, none);
        let scrolled = -handle.offset().y;
        assert!((px(600.)..=px(1000.)).contains(&scrolled), "{scrolled:?}");

        // With Shift the thumb jumps to the pointer.
        cx.simulate_mouse_down(lane(380.), MouseButton::Left, Modifiers::shift());
        assert_eq!(handle.offset().y, px(-3600.));
        cx.simulate_mouse_up(lane(380.), MouseButton::Left, none);
    }
}
