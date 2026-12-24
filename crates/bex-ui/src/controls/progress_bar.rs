use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Bounds, ElementId, IntoElement, ParentElement as _,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    point, px, relative, size,
};

use super::waiting::waiting;
use crate::{ActiveTheme as _, ControlExt as _, metrics};

/// How long the bar takes to follow a new value.
const BLEND: Duration = Duration::from_millis(100);
/// How long the short bar takes to cross while the length of the work is unknown.
const CROSS: Duration = Duration::from_millis(1200);
/// The part of the track the moving bar covers.
const PART: f32 = 1. / 3.;

/// How far an operation is, or that something is still going on.
///
/// A [`crate::Meter`] says how full something is; this says that work is being done. Take it out of the tree when the
/// work ends: the waiting bar moves, and a bar that nobody needs keeps the window drawing. One that is scrolled out of
/// sight does not.
#[derive(IntoElement)]
pub struct ProgressBar {
    id: SharedString,
    name: SharedString,
    value: Option<f32>,
}

/// The value on the screen and the one before it.
struct Shown {
    from: f32,
    to: f32,
    changes: usize,
}

impl ProgressBar {
    /// A bar filled to `fraction`, from 0 to 1. `name` says what is in progress: "Copying 12 items to Backup".
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>, fraction: f32) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            value: Some(if fraction.is_finite() {
                fraction.clamp(0., 1.)
            } else {
                0.
            }),
        }
    }

    /// A bar for work of unknown length. Nothing shows in the first 300 ms.
    pub fn waiting(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            value: None,
        }
    }
}

impl RenderOnce for ProgressBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors;
        let radius = metrics::METER_HEIGHT / 2.;
        let track = div()
            .control(self.id.clone(), Role::ProgressIndicator, self.name)
            .relative()
            .w_full()
            .h(metrics::METER_HEIGHT)
            .rounded(radius)
            .overflow_hidden();
        let fill = div()
            .absolute()
            .top_0()
            .h_full()
            .rounded(radius)
            .bg(colors.accent_fill_color_default);

        let Some(value) = self.value else {
            let id = SharedString::from(format!("{}.waiting", self.id));
            let color = colors.accent_fill_color_default;
            return track.child(waiting(id, window, cx, move |track, time, window| {
                let width = track.size.width;
                let (left, width, color) = match time {
                    Some(time) => {
                        let t = (time.as_secs_f32() / CROSS.as_secs_f32()).fract();
                        (width * (-PART + t * (1. + PART)), width * PART, color)
                    }
                    // Still, but not to be taken for finished.
                    None => (px(0.), width, color.opacity(0.5)),
                };
                let part = Bounds::new(
                    point(track.left() + left, track.top()),
                    size(width, track.size.height),
                );
                // The rounded ends of the track don't clip what is painted in it, so keep the bar inside.
                window.paint_quad(gpui::fill(part.intersect(&track), color).corner_radii(radius));
            }));
        };

        let shown = window.use_keyed_state(
            SharedString::from(format!("{}.value", self.id)),
            cx,
            |_, _| Shown {
                from: value,
                to: value,
                changes: 0,
            },
        );
        let (from, changes) = shown.update(cx, |shown, _| {
            if shown.to != value {
                shown.from = shown.to;
                shown.to = value;
                shown.changes += 1;
            }
            (shown.from, shown.changes)
        });
        track
            .aria_numeric_value(f64::from(value * 100.).round())
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .bg(colors.control_alt_fill_color_quarternary)
            .child(fill.left_0().with_animation(
                ElementId::NamedInteger(format!("{}.blend", self.id).into(), changes as u64),
                Animation::new(BLEND),
                move |fill, t| fill.w(relative(from + (value - from) * t)),
            ))
    }
}
