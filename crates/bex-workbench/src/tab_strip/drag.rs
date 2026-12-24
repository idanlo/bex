//! Moving a tab to another place in its strip with the mouse.
//!
//! The tabs make room while the tab is held, so what the person sees is what they get when they let go. Away from the
//! strip the tab goes back to where it was.

use std::time::Instant;

use bex_ui::{ActiveTheme as _, Elevation, ElevationExt as _, metrics, motion};
use gpui::{
    Along as _, AnyElement, Axis, Context, DispatchPhase, Div, EntityId, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Stateful,
    Styled as _, Window, canvas, deferred, div, px,
};

use super::{TabLook, TabStrip};
use crate::ShellLayout;

/// How far the pointer goes before a press is a drag, as in Windows.
const THRESHOLD: Pixels = px(4.);
/// How far beside the strip the pointer can be and still hold the tab in it.
const REACH: Pixels = px(32.);

/// The tab that is held with the mouse.
pub(super) struct TabDrag {
    tab: EntityId,
    /// Its place before.
    from: usize,
    press: Point<Pixels>,
    pointer: Point<Pixels>,
    /// Set when the pointer has gone far enough: the places of the tabs, and where the tab is held.
    held: Option<Held>,
}

#[derive(Clone, Copy)]
struct Held {
    /// The start of the first tab, as if the strip were not scrolled.
    first: Pixels,
    /// From one tab to the next. They all have the same size.
    stride: Pixels,
    /// From the start of the tab to the pointer.
    grip: Pixels,
}

/// A tab on its way to its new place.
pub(super) struct Slide {
    tab: EntityId,
    /// How far from its new place it started.
    from: Pixels,
    started: Instant,
}

impl Slide {
    /// How far it still has to go.
    fn rest(&self, now: Instant) -> Option<Pixels> {
        let t =
            now.duration_since(self.started).as_secs_f32() / motion::DURATION_MOVE.as_secs_f32();
        (t < 1.).then(|| self.from * (1. - motion::ease_in_out(t)))
    }
}

impl TabStrip {
    pub(super) fn press_tab(
        &mut self,
        tab: EntityId,
        index: usize,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.drag = Some(TabDrag {
            tab,
            from: index,
            press: event.position,
            pointer: event.position,
            held: None,
        });
        cx.notify();
    }

    fn drag_tab(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let axis = strip_axis(cx);
        let (first, second) = (
            self.scroll.bounds_for_item(0),
            self.scroll.bounds_for_item(1),
        );
        let scrolled = self.scroll.offset().along(axis);
        let strip = self.scroll.bounds();
        let (Some(drag), Some(workbench)) = (&mut self.drag, self.workbench.upgrade()) else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The button came up outside the window.
            self.drag = None;
            cx.notify();
            return;
        }
        drag.pointer = event.position;
        let tab = drag.tab;
        let (count, index) = {
            let workbench = workbench.read(cx);
            let mut tabs = workbench.tabs();
            (tabs.len(), tabs.position(|other| other.entity_id() == tab))
        };
        let Some(index) = index else {
            // It closed by itself.
            self.drag = None;
            cx.notify();
            return;
        };

        let held = match drag.held {
            Some(held) => held,
            None => {
                let moved = event.position - drag.press;
                let (Some(first), true) = (
                    first.filter(|_| count > 1),
                    moved.x.abs() >= THRESHOLD || moved.y.abs() >= THRESHOLD,
                ) else {
                    return;
                };
                let start = first.origin.along(axis);
                let stride = second.map_or(first.size.along(axis), |second| {
                    second.origin.along(axis) - start
                });
                *drag.held.insert(Held {
                    first: start,
                    stride,
                    grip: drag.press.along(axis) - (start + stride * index as f32 + scrolled),
                })
            }
        };
        let to = if is_near(event.position, strip, axis) {
            let start = event.position.along(axis) - held.grip - held.first - scrolled;
            ((start / held.stride).round().max(0.) as usize).min(count - 1)
        } else {
            drag.from.min(count - 1)
        };
        if to != index {
            self.make_room(index, to, held.stride, cx);
            workbench.update(cx, |workbench, cx| workbench.move_tab(index, to, cx));
            self.scroll.scroll_to_item(to);
        }
        cx.notify();
    }

    /// The tabs between two places move by one, and are seen moving.
    fn make_room(&mut self, from: usize, to: usize, stride: Pixels, cx: &mut Context<Self>) {
        let Some(workbench) = self.workbench.upgrade().filter(|_| !cx.reduce_motion()) else {
            return;
        };
        let (between, step) = if from < to {
            (from + 1..to + 1, stride)
        } else {
            (to..from, -stride)
        };
        let moved: Vec<_> = workbench
            .read(cx)
            .tabs()
            .map(|tab| tab.entity_id())
            .skip(between.start)
            .take(between.len())
            .collect();
        let now = cx.background_executor().now();
        for tab in moved {
            // One that is still on its way goes on from where it is.
            let rest = self.slides.iter().find(|slide| slide.tab == tab);
            let from = step + rest.and_then(|slide| slide.rest(now)).unwrap_or_default();
            self.slides
                .retain(|slide| slide.tab != tab && slide.rest(now).is_some());
            self.slides.push(Slide {
                tab,
                from,
                started: now,
            });
        }
    }

    /// Follows the pointer while a tab is held, wherever it goes.
    pub(super) fn track_drag(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.drag.as_ref()?;
        let strip = cx.weak_entity();
        Some(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    window.on_mouse_event({
                        let strip = strip.clone();
                        move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                strip.update(cx, |strip, cx| strip.drag_tab(event, cx)).ok();
                            }
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            strip
                                .update(cx, |strip, cx| {
                                    strip.drag = None;
                                    cx.notify();
                                })
                                .ok();
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        )
    }

    /// Draws a tab where it is: held by the pointer, on its way, or simply in its place.
    pub(super) fn place_tab(
        &self,
        tab: Stateful<Div>,
        look: &TabLook,
        count: usize,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (entity, index) = (look.entity, look.index);
        let axis = strip_axis(cx);
        let shift = |tab: Stateful<Div>, by: Pixels| match axis {
            Axis::Horizontal => tab.left(by),
            Axis::Vertical => tab.top(by),
        };
        // Its place in the strip stays where it is. Without it the strip would get shorter with the last tab, and scroll.
        let slot = || div().flex_none();
        let drag = self.drag.as_ref().filter(|drag| drag.tab == entity);
        if let Some((drag, held)) = drag.and_then(|drag| Some((drag, drag.held?)))
            && is_near(drag.pointer, self.scroll.bounds(), axis)
        {
            let scrolled = self.scroll.offset().along(axis);
            let start = drag.pointer.along(axis) - held.grip - held.first - scrolled;
            let last = held.stride * count.saturating_sub(1) as f32;
            let by = start.clamp(Pixels::ZERO, last) - held.stride * index as f32;
            let theme = cx.theme();
            let tab = shift(tab, by)
                .bg(theme.colors.solid_background_fill_color_tertiary)
                .text_color(theme.colors.text_fill_color_primary)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .elevation(Elevation::Flyout, &theme);
            // Above its neighbours, also those after it.
            return slot().child(deferred(tab)).into_any_element();
        }
        let slide = self.slides.iter().find(|slide| slide.tab == entity);
        let now = cx.background_executor().now();
        match slide.and_then(|slide| slide.rest(now)) {
            Some(rest) => {
                window.request_animation_frame();
                slot().child(shift(tab, rest)).into_any_element()
            }
            None => tab.into_any_element(),
        }
    }
}

fn strip_axis(cx: &gpui::App) -> Axis {
    if ShellLayout::get(cx).side_tabs {
        Axis::Vertical
    } else {
        Axis::Horizontal
    }
}

/// Whether the pointer is still at the strip. Beyond its ends it is: a tab is thrown to the end that way.
fn is_near(pointer: Point<Pixels>, strip: gpui::Bounds<Pixels>, axis: Axis) -> bool {
    let across = axis.invert();
    let start = strip.origin.along(across);
    let end = start + strip.size.along(across);
    let pointer = pointer.along(across);
    pointer >= start - REACH && pointer <= end + REACH
}
