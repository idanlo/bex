//! A bar to set something along a line: the place in a sound, and how loud it is.
//!
//! `bex-ui` has none yet. This is made of its pieces, so that it can move there as it is.

use std::{cell::Cell, rc::Rc};

use bex_ui::{ActiveTheme as _, ControlExt as _, FocusExt as _, metrics};
use gpui::{
    App, Bounds, DispatchPhase, FocusHandle, HitboxBehavior, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Orientation, ParentElement as _,
    Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    canvas, div, point, prelude::FluentBuilder as _, px, size,
};

const TRACK: Pixels = px(4.);
const THUMB: Pixels = px(16.);
/// The accent dot in the thumb, resting and while it is held.
const DOT: (Pixels, Pixels) = (px(8.), px(10.));

type MoveHandler = Rc<dyn Fn(f32, bool, &mut Window, &mut App)>;

/// The thumb shows under the pointer and while it is dragged, or while the keyboard is on the bar.
#[derive(IntoElement)]
pub(crate) struct Slider {
    id: SharedString,
    name: SharedString,
    value: f32,
    says: SharedString,
    disabled: bool,
    focus: Option<FocusHandle>,
    on_move: Option<MoveHandler>,
}

impl Slider {
    /// `value` is from 0 to 1, and `says` is what it means: "1 minute 12 seconds of 3 minutes".
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        value: f32,
        says: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            value: value.clamp(0., 1.),
            says: says.into(),
            disabled: false,
            focus: None,
            on_move: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }

    /// Called with the new value while the pointer moves, and with `true` when it is let go.
    pub fn on_move(mut self, handler: impl Fn(f32, bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_move = Some(Rc::new(handler));
        self
    }
}

/// The value at a place on the bar. The thumb stays within it.
fn value_at(x: Pixels, bar: Bounds<Pixels>) -> f32 {
    let way = (bar.size.width - THUMB).max(px(1.));
    ((x - bar.left() - THUMB / 2.) / way).clamp(0., 1.)
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let held = window
            .use_keyed_state(
                SharedString::from(format!("{}.held", self.id)),
                cx,
                |_, _| Rc::new(Cell::new(false)),
            )
            .read(cx)
            .clone();
        let focused = self
            .focus
            .as_ref()
            .is_some_and(|it| it.is_focused(window) && window.last_input_was_keyboard());
        let (value, disabled) = (self.value, self.disabled);
        let on_move = self.on_move.filter(|_| !disabled);
        let bar = canvas(
            {
                let held = held.clone();
                move |bounds, window, _| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    if held.get() {
                        window.capture_pointer(hitbox.id); // hitboxes are new in every frame
                    }
                    hitbox
                }
            },
            move |bounds, hitbox, window, _| {
                let quad = |from: Pixels, to: Pixels, color| {
                    let top = bounds.center().y - TRACK / 2.;
                    let at = Bounds::new(point(from, top), size(to - from, TRACK));
                    gpui::fill(at, color).corner_radii(TRACK / 2.)
                };
                let middle = bounds.left() + THUMB / 2. + (bounds.size.width - THUMB) * value;
                window.paint_quad(quad(
                    bounds.left(),
                    bounds.right(),
                    match disabled {
                        true => colors.control_strong_fill_color_disabled,
                        false => colors.control_strong_fill_color_default,
                    },
                ));
                let lit = !disabled && (held.get() || hitbox.is_hovered(window) || focused);
                if value > 0. && !disabled {
                    // Without its thumb the bar begins and ends where the track does.
                    let end = match lit {
                        true => middle,
                        false => bounds.left() + bounds.size.width * value,
                    };
                    window.paint_quad(quad(
                        bounds.left(),
                        end.max(bounds.left() + TRACK),
                        colors.accent_fill_color_default,
                    ));
                }
                if lit {
                    let round = |side: Pixels, color| {
                        let middle = point(middle, bounds.center().y);
                        gpui::fill(Bounds::centered_at(middle, size(side, side)), color)
                            .corner_radii(side / 2.)
                    };
                    window.paint_quad(round(
                        THUMB + metrics::STROKE_WIDTH * 2.,
                        colors.control_stroke_color_secondary,
                    ));
                    window.paint_quad(round(THUMB, colors.control_solid_fill_color_default));
                    let dot = if held.get() { DOT.1 } else { DOT.0 };
                    window.paint_quad(round(dot, colors.accent_fill_color_default));
                }
                let Some(on_move) = on_move else { return };
                // Whether the thumb shows depends on the pointer, and nobody else draws the bar again for that.
                let was_over = hitbox.is_hovered(window);
                window.on_mouse_event({
                    let (held, on_move) = (held.clone(), on_move.clone());
                    let hitbox = hitbox.clone();
                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        held.set(true);
                        window.capture_pointer(hitbox.id);
                        on_move(value_at(event.position.x, bounds), false, window, cx);
                    }
                });
                window.on_mouse_event({
                    let (held, on_move) = (held.clone(), on_move.clone());
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        if !held.get() {
                            if hitbox.is_hovered(window) != was_over {
                                window.refresh();
                            }
                            return;
                        }
                        // The button may have come up outside the window.
                        let ends = event.pressed_button != Some(MouseButton::Left);
                        held.set(!ends);
                        on_move(value_at(event.position.x, bounds), ends, window, cx);
                        cx.stop_propagation();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && held.replace(false)
                    {
                        window.release_pointer();
                        on_move(value_at(event.position.x, bounds), true, window, cx);
                        cx.stop_propagation();
                    }
                });
            },
        )
        .size_full();
        div()
            .control(self.id, Role::Slider, self.name)
            .aria_orientation(Orientation::Horizontal)
            .aria_value(self.says)
            .aria_numeric_value(f64::from(value))
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(1.)
            .when(disabled, |bar| bar.aria_disabled(true))
            .h(metrics::SPACE_XL)
            .w_full()
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .when_some(self.focus.filter(|_| !disabled), |bar, handle| {
                bar.track_focus(&handle).focus_ring(&theme)
            })
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_stays_on_the_bar() {
        let bar = Bounds::new(point(px(100.), px(0.)), size(px(216.), px(24.)));
        assert_eq!(value_at(px(0.), bar), 0.);
        assert_eq!(value_at(px(108.), bar), 0.);
        assert_eq!(value_at(px(208.), bar), 0.5);
        assert_eq!(value_at(px(400.), bar), 1.);
    }
}
