use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, EntityId, HitboxBehavior, Hsla, IntoElement,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Orientation,
    ParentElement as _, PathBuilder, Pixels, Point, RenderOnce, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, canvas,
    container_query, div, fill, point, prelude::FluentBuilder as _, px, size,
};

use crate::{
    ActiveTheme as _, ControlExt as _, Elevation, ElevationExt as _, TypeExt as _, metrics,
};

/// How long the button is held in the lane before the pages or rows start to follow each other, and how fast they do.
const REPEAT_DELAY: Duration = Duration::from_millis(300);
const REPEAT: Duration = Duration::from_millis(60);
/// Room for an arrow at each end. The thumb never goes there, so that it stays where it is when the arrows show.
const ARROW_ROOM: Pixels = metrics::SCROLLBAR_LANE;
/// A bar shorter than this has no arrows: there would be no room for the thumb.
const ARROWS_FROM: Pixels = px(96.);

type DragLabel = Rc<dyn Fn(&mut App) -> Option<SharedString>>;

/// The scroll bar of a list, a tree or a page. It is there whenever there is something to scroll: in a folder of 40,000
/// files the position is information.
///
/// Put it over the end of the pane that scrolls, after the content, inside a parent that is `.relative()`. For a list that
/// also scrolls sideways use a [`crate::ScrollPane`], which finds the place for both bars.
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
/// At rest it is a thin line. Under the pointer it gets its full width and an arrow at each end, as everywhere in
/// Windows 11.
///
/// Dragging the thumb follows the pointer. A click beside it goes one page towards the pointer and goes on while the
/// button is held; with Shift the thumb jumps to the pointer. An arrow goes one row, see [`Scrollbar::row`]. All of the
/// lane, [`metrics::SCROLLBAR_LANE`] wide, takes the pointer, so keep content out of it. The keyboard scrolls the list
/// itself. With nothing to scroll the bar is not there at all, for accessibility tools neither.
#[derive(IntoElement)]
pub struct Scrollbar {
    id: SharedString,
    handle: ScrollHandle,
    horizontal: bool,
    row: Option<Pixels>,
    shares_corner: bool,
    drag_label: Option<DragLabel>,
}

/// What the button that is down in the lane does.
#[derive(Default)]
enum Held {
    #[default]
    Nothing,
    /// The thumb follows the pointer, which is this far from the thumb's start.
    Thumb(Pixels),
    /// Pages or rows go by.
    Repeats { _repeat: Task<()> },
}

impl Held {
    fn is_something(&self) -> bool {
        !matches!(self, Self::Nothing)
    }
}

/// One press on something beside the thumb.
#[derive(Clone, Copy)]
enum Step {
    /// A page towards this place along the track, until the thumb is there.
    Page(Pixels),
    /// This far, until the end.
    By(Pixels),
}

#[derive(Default)]
struct Pointer {
    held: Held,
    /// The pointer is over the lane.
    over: bool,
}

type State = Rc<RefCell<Pointer>>;

impl Scrollbar {
    /// The bar at the right edge, for an element with `.track_scroll(handle)`.
    pub fn vertical(id: impl Into<SharedString>, handle: &ScrollHandle) -> Self {
        Self {
            id: id.into(),
            handle: handle.clone(),
            horizontal: false,
            row: None,
            shares_corner: false,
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

    /// How far one press on an arrow goes. The height of a row of the list unless said otherwise.
    pub fn row(mut self, row: Pixels) -> Self {
        self.row = Some(row);
        self
    }

    /// For an element with a bar along each edge, both over its content: while the other one shows, this one ends before
    /// the corner. A [`crate::ScrollPane`] does this by itself.
    pub fn shares_corner(mut self) -> Self {
        self.shares_corner = true;
        self
    }

    /// For a pane that gives each bar a place of its own.
    pub(super) fn alone(mut self) -> Self {
        self.shares_corner = false;
        self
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

/// The room for an arrow at each end of a bar of this length.
fn arrow_room(length: Pixels) -> Pixels {
    if length >= ARROWS_FROM {
        ARROW_ROOM
    } else {
        px(0.)
    }
}

/// `lane` is the length the thumb can move in, `view` how much of the content is visible, `hidden` how much is not, and `scrolled` how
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

    /// What the other bar of this element could scroll.
    fn hidden_across(&self) -> Pixels {
        let hidden = self.handle.max_offset();
        if self.horizontal { hidden.y } else { hidden.x }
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

    /// Returns whether there was still a way to go.
    fn step(&self, step: Step, track: Pixels) -> bool {
        let Some(thumb) = self.thumb(track) else {
            return false;
        };
        let by = match step {
            Step::By(by) => by,
            Step::Page(target) if target < thumb.start => -self.view(),
            Step::Page(target) if target > thumb.start + thumb.length => self.view(),
            Step::Page(_) => return false,
        };
        let before = self.scrolled();
        self.scroll_to(before + by);
        self.scrolled() != before
    }
}

impl RenderOnce for Scrollbar {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        // The bar is made when the content before it has been laid out. In `render` itself the handle still has the sizes of
        // the frame before, and nothing would ask for another frame to put a wrong bar right.
        container_query(move |_, window, cx| self.bar(window, cx))
            .absolute()
            .top_0()
            .left_0()
    }
}

impl Scrollbar {
    fn bar(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let axis = Axis {
            handle: self.handle,
            horizontal: self.horizontal,
        };
        if axis.hidden() <= px(0.) {
            return div().into_any_element();
        }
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
        let dragged = matches!(state.borrow().held, Held::Thumb(_));
        // Where two bars meet, the corner belongs to neither.
        let corner = if self.shares_corner && axis.hidden_across() > px(0.) {
            metrics::SCROLLBAR_LANE
        } else {
            px(0.)
        };
        let length = axis.view() - corner;
        let arrows = arrow_room(length);
        let label = self
            .drag_label
            .filter(|_| dragged)
            .and_then(|label| label(cx))
            .zip(axis.thumb(length - arrows * 2.));
        let row = self.row.unwrap_or(theme.sizes.row_height);
        let progress = f64::from(axis.scrolled() / axis.hidden()) * 100.;

        let bar = div()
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
            // Windows gets this as a value that can only be read: AccessKit lets nobody set the value of a scroll bar.
            .aria_numeric_value(progress)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .absolute()
            .map(|bar| {
                if self.horizontal {
                    bar.left_0()
                        .right(corner)
                        .bottom_0()
                        .h(metrics::SCROLLBAR_LANE)
                } else {
                    bar.top_0()
                        .bottom(corner)
                        .right_0()
                        .w(metrics::SCROLLBAR_LANE)
                }
            })
            .child(lane(axis, state, view, row, &theme.colors))
            .when_some(label, |bar, (text, thumb)| {
                bar.child(
                    div()
                        .absolute()
                        .right(metrics::SCROLLBAR_LANE + metrics::SPACE_XS)
                        .top(arrows + thumb.start + (thumb.length - px(28.)) / 2.)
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
            });
        div().relative().size_full().child(bar).into_any_element()
    }
}

/// Paints the thumb and listens to the pointer.
///
/// The listeners are there in every frame and look at [`Pointer`] when an event comes. Were they there only while the
/// button is down, a button that comes up before the next frame would find nobody listening, and the pages would go on.
fn lane(
    axis: Axis,
    state: State,
    view: EntityId,
    row: Pixels,
    colors: &crate::Colors,
) -> impl IntoElement + use<> {
    let color = colors.control_strong_fill_color_default;
    let backdrop = colors.subtle_fill_color_secondary;
    let measured = axis.clone();
    canvas(
        move |lane, window, _| {
            let length = if measured.horizontal {
                lane.size.width
            } else {
                lane.size.height
            };
            let arrows = arrow_room(length);
            let track = length - arrows * 2.;
            let thumb = measured.thumb(track)?;
            // The wheel goes through to the list.
            let hitbox = window.insert_hitbox(lane, HitboxBehavior::BlockMouseExceptScroll);
            Some((hitbox, thumb, arrows, track))
        },
        move |lane, prepared, window, _| {
            let Some((hitbox, thumb, arrows, track)) = prepared else {
                return;
            };
            let wide = {
                let state = state.borrow();
                state.over || state.held.is_something()
            };
            if wide {
                window.paint_quad(fill(lane, backdrop));
                if arrows > px(0.) {
                    paint_arrow(lane, axis.horizontal, false, color, window);
                    paint_arrow(lane, axis.horizontal, true, color, window);
                }
            }
            window.paint_quad(
                fill(
                    thumb_bounds(
                        lane,
                        arrows + thumb.start,
                        thumb.length,
                        axis.horizontal,
                        wide,
                    ),
                    color,
                )
                .corner_radii(metrics::SCROLLBAR_THUMB / 2.),
            );
            // Where the track begins, along the bar.
            let start = axis.along(lane.origin) + arrows;

            window.on_mouse_event({
                let (hitbox, state) = (hitbox.clone(), state.clone());
                move |_: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let over = hitbox.is_hovered(window);
                    if std::mem::replace(&mut state.borrow_mut().over, over) != over {
                        cx.notify(view);
                    }
                }
            });
            window.on_mouse_event({
                let state = state.clone();
                move |_: &MouseExitEvent, _, _, cx| {
                    if std::mem::take(&mut state.borrow_mut().over) {
                        cx.notify(view);
                    }
                }
            });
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
                    } else if at < px(0.) || at > track {
                        repeat(
                            Step::By(if at < px(0.) { -row } else { row }),
                            &axis,
                            track,
                            view,
                            cx,
                        )
                    } else if event.modifiers.shift {
                        drag_to(&axis, thumb, at - thumb.length / 2.);
                        Held::Thumb(thumb.length / 2.)
                    } else {
                        repeat(Step::Page(at), &axis, track, view, cx)
                    };
                    state.borrow_mut().held = held;
                    cx.notify(view);
                }
            });
            // In the capture phase and for all of the window: the thumb stays with the pointer when that leaves the lane.
            window.on_mouse_event({
                let (axis, state) = (axis.clone(), state.clone());
                move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || !state.borrow().held.is_something() {
                        return;
                    }
                    if event.pressed_button != Some(MouseButton::Left) {
                        // The button came up outside the window.
                        state.borrow_mut().held = Held::Nothing;
                        cx.notify(view);
                        return;
                    }
                    if let Held::Thumb(grab) = state.borrow().held {
                        let before = axis.scrolled();
                        drag_to(&axis, thumb, axis.along(event.position) - start - grab);
                        // In a short list many places of the pointer are one place of the list.
                        if axis.scrolled() != before {
                            cx.notify(view);
                        }
                    }
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                let mut state = state.borrow_mut();
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && state.held.is_something()
                {
                    state.held = Held::Nothing;
                    // While the button was down nobody asked where the pointer is.
                    state.over = lane.contains(&event.position);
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

/// The thumb begins `start` along the bar. At rest it is a thin line in the middle of where it is when it is `wide`.
fn thumb_bounds(
    lane: Bounds<Pixels>,
    start: Pixels,
    length: Pixels,
    horizontal: bool,
    wide: bool,
) -> Bounds<Pixels> {
    let thickness = if wide {
        metrics::SCROLLBAR_THUMB
    } else {
        metrics::SCROLLBAR_THUMB_REST
    };
    let across = metrics::SCROLLBAR_INSET + (metrics::SCROLLBAR_THUMB + thickness) / 2.;
    if horizontal {
        Bounds::new(
            point(lane.left() + start, lane.bottom() - across),
            size(length, thickness),
        )
    } else {
        Bounds::new(
            point(lane.right() - across, lane.top() + start),
            size(thickness, length),
        )
    }
}

/// A small triangle at the start or the `end` of the bar, pointing away from the middle.
fn paint_arrow(
    lane: Bounds<Pixels>,
    horizontal: bool,
    end: bool,
    color: Hsla,
    window: &mut Window,
) {
    let (half, height) = (px(4.), px(5.));
    // In line with the thumb, and in the middle of its room along the bar.
    let across = metrics::SCROLLBAR_INSET + metrics::SCROLLBAR_THUMB / 2.;
    let along = |edge: Pixels, sign: f32| edge + ARROW_ROOM / 2. * sign;
    let (tip, base) = if end {
        (height / 2., -height / 2.)
    } else {
        (-height / 2., height / 2.)
    };
    let corners = if horizontal {
        let x = if end {
            along(lane.right(), -1.)
        } else {
            along(lane.left(), 1.)
        };
        let y = lane.bottom() - across;
        [
            point(x + tip, y),
            point(x + base, y - half),
            point(x + base, y + half),
        ]
    } else {
        let y = if end {
            along(lane.bottom(), -1.)
        } else {
            along(lane.top(), 1.)
        };
        let x = lane.right() - across;
        [
            point(x, y + tip),
            point(x - half, y + base),
            point(x + half, y + base),
        ]
    };
    let mut path = PathBuilder::fill();
    path.move_to(corners[0]);
    path.line_to(corners[1]);
    path.line_to(corners[2]);
    path.close();
    match path.build() {
        Ok(path) => window.paint_path(path, color),
        Err(error) => log::warn!("cannot draw the arrow of a scroll bar: {error}"),
    }
}

/// Takes one step now and goes on after a while, until there is nowhere to go. The task lives as long as the button is
/// down.
fn repeat(step: Step, axis: &Axis, track: Pixels, view: EntityId, cx: &mut App) -> Held {
    axis.step(step, track);
    let axis = axis.clone();
    let task = cx.spawn(async move |cx| {
        let mut wait = REPEAT_DELAY;
        loop {
            cx.background_executor().timer(wait).await;
            wait = REPEAT;
            if !axis.step(step, track) {
                return;
            }
            cx.update(|cx| cx.notify(view));
        }
    });
    Held::Repeats { _repeat: task }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, InteractiveElement as _, Modifiers, Render, TestAppContext,
        TestBackgroundExecutorExt as _, uniform_list,
    };

    use super::*;
    use crate::{
        Theme, ThemeChoice,
        controls::{at_once, press_and_move},
    };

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

        // Between the arrows are 368 px, of which the thumb takes a tenth. Half of its way shows the middle.
        let half = 368. * 0.9 / 2.;
        cx.simulate_mouse_down(lane(20.), MouseButton::Left, none);
        cx.simulate_mouse_move(lane(20. + half), MouseButton::Left, none);
        assert_eq!(handle.offset().y, px(-1800.));
        // Off the lane it still follows.
        cx.simulate_mouse_move(point(px(100.), px(900.)), MouseButton::Left, none);
        assert_eq!(handle.offset().y, px(-3600.));
        cx.simulate_mouse_up(lane(390.), MouseButton::Left, none);
        cx.simulate_mouse_move(lane(100.), None, none);
        assert_eq!(handle.offset().y, px(-3600.));

        // A click beside the thumb is one page, and only one.
        cx.simulate_mouse_down(lane(20.), MouseButton::Left, none);
        assert_eq!(handle.offset().y, px(-3200.));
        cx.simulate_mouse_up(lane(20.), MouseButton::Left, none);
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

        // An arrow goes one row, and on while it is held.
        let before = handle.offset().y;
        cx.simulate_mouse_down(lane(8.), MouseButton::Left, none);
        assert_eq!(handle.offset().y, before + px(28.));
        cx.executor().advance_clock(REPEAT_DELAY);
        cx.run_until_parked();
        assert_eq!(handle.offset().y, before + px(56.));
        cx.simulate_mouse_up(lane(8.), MouseButton::Left, none);
        cx.simulate_mouse_down(lane(392.), MouseButton::Left, none);
        cx.simulate_mouse_up(lane(392.), MouseButton::Left, none);
        assert_eq!(handle.offset().y, before + px(28.));

        // With Shift the thumb jumps to the pointer.
        cx.simulate_mouse_down(lane(380.), MouseButton::Left, Modifiers::shift());
        assert_eq!(handle.offset().y, px(-3600.));
        cx.simulate_mouse_up(lane(380.), MouseButton::Left, none);
    }

    #[gpui::test]
    fn a_press_is_over_before_the_next_frame(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let handle = ScrollHandle::new();
        let window = cx.add_window({
            let handle = handle.clone();
            |_, _| Page { handle }
        });
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(400.), px(400.)));
        cx.run_until_parked();
        let lane = |y: f32| point(px(393.), px(y));
        let wait = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..20 {
                cx.executor().advance_clock(REPEAT_DELAY);
                cx.run_until_parked();
            }
        };
        // In the lane one page, on an arrow one row, and nothing goes on.
        at_once(press_and_move(&[lane(300.)], true), &mut cx);
        wait(&mut cx);
        assert_eq!(handle.offset().y, px(-400.));
        at_once(press_and_move(&[lane(392.)], true), &mut cx);
        wait(&mut cx);
        assert_eq!(handle.offset().y, px(-428.));
        at_once(press_and_move(&[lane(8.)], true), &mut cx);
        wait(&mut cx);
        assert_eq!(handle.offset().y, px(-400.));

        // The thumb goes along with the first move already.
        let thumb = 16. + 368. * 0.9 * (400. / 3600.) + 4.;
        at_once(press_and_move(&[lane(thumb), lane(399.)], false), &mut cx);
        assert_eq!(handle.offset().y, px(-3600.));
        cx.simulate_mouse_up(lane(399.), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(lane(100.), None, Modifiers::none());
        assert_eq!(handle.offset().y, px(-3600.));
    }

    /// A page that scrolls both ways, with both bars over it.
    struct Sheet {
        handle: ScrollHandle,
    }

    impl Render for Sheet {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("sheet")
                        .size_full()
                        .overflow_scroll()
                        .track_scroll(&self.handle)
                        .child(div().h(px(4000.)).w(px(500.))),
                )
                .child(Scrollbar::vertical("down", &self.handle).shares_corner())
                .child(Scrollbar::horizontal("across", &self.handle).shares_corner())
        }
    }

    #[gpui::test]
    fn two_bars_are_right_in_the_first_frame(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|_, _| Sheet {
            handle: ScrollHandle::new(),
        });
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        for (width, both) in [(300., true), (800., false), (300., true)] {
            cx.simulate_resize(size(px(width), px(200.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let down = cx.debug_bounds("down").expect("the bar at the right");
            assert_eq!(down.bottom(), px(if both { 184. } else { 200. }));
            let across = cx.debug_bounds("across");
            assert_eq!(
                across.map(|bar| (bar.right(), bar.bottom())),
                both.then_some((px(width - 16.), px(200.)))
            );
        }
    }

    const ROWS: usize = 500_000;

    struct Long {
        handle: UniformListScrollHandle,
    }

    impl Render for Long {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(
                    uniform_list("rows", ROWS, |rows, _, _| {
                        rows.map(|row| {
                            div()
                                .control(format!("row:{row}"), Role::ListItem, "row")
                                .h(px(28.))
                                .w_full()
                        })
                        .collect::<Vec<_>>()
                    })
                    .size_full()
                    .track_scroll(&self.handle),
                )
                .child(Scrollbar::for_list("rows.scrollbar", &self.handle))
        }
    }

    #[gpui::test]
    fn half_a_million_rows_stay_on_whole_pixels(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let handle = UniformListScrollHandle::new();
        let window = cx.add_window({
            let handle = handle.clone();
            |_, _| Long { handle }
        });
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(400.), px(601.)));
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            // Two are enough, and there may be more without anything to draw: after quick input GPUI keeps the screen
            // awake for a second.
            for _ in 0..2 {
                cx.platform_window().simulate_scheduled_frame();
                cx.run_until_parked();
            }
        };
        settle(&mut cx);
        let none = Modifiers::none();
        let lane = |y: f32| point(px(393.), px(y));
        cx.simulate_mouse_down(lane(20.), MouseButton::Left, none);
        for y in (21..600).step_by(3) {
            cx.simulate_mouse_move(lane(y as f32), MouseButton::Left, none);
            settle(&mut cx);
            let offset = -handle.0.borrow().base_handle.offset().y;
            assert_eq!(offset, offset.round());
            // The first row that is wholly on the screen, and its neighbour, are where the arithmetic says.
            let row = (f64::from(offset) / 28.).ceil() as usize;
            for row in row..(row + 2).min(ROWS) {
                let id: &'static str = Box::leak(format!("row:{row}").into_boxed_str());
                let bounds = cx.debug_bounds(id).expect("the row is on the screen");
                let expected = row as f64 * 28. - f64::from(offset);
                assert_eq!(f64::from(bounds.top()), expected, "{row} at {offset:?}");
                assert_eq!(bounds.size.height, px(28.));
            }
        }
        let last = cx.debug_bounds("row:499999").expect("the last row");
        assert_eq!(last.bottom(), px(601.), "the end shows the last row whole");
        cx.simulate_mouse_up(lane(590.), MouseButton::Left, none);
        settle(&mut cx);
        // One press on the upper arrow is exactly one row, also at the far end.
        cx.simulate_mouse_down(lane(8.), MouseButton::Left, none);
        cx.simulate_mouse_up(lane(8.), MouseButton::Left, none);
        settle(&mut cx);
        let last = cx.debug_bounds("row:499998").expect("the row before");
        assert_eq!(last.bottom(), px(601.));
    }
}
