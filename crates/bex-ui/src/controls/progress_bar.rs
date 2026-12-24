use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, ElementId, IntoElement, ParentElement as _, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TimedTransformation,
    Transformation, Window, container_query, div, point, px, relative,
};

use super::waiting::{moving, waited};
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
/// work ends: the waiting bar moves, and a bar that nobody needs keeps the graphics card busy. One that is scrolled out
/// of sight does not, and no view is drawn again for the movement.
#[derive(IntoElement)]
pub struct ProgressBar {
    id: SharedString,
    name: SharedString,
    value: Option<f32>,
}

/// The way of the bar from one value to the next.
struct Shown {
    from: f32,
    to: f32,
    since: Instant,
    changes: usize,
}

impl Shown {
    /// What is on the screen.
    fn at(&self, now: Instant) -> f32 {
        let part = (now - self.since).as_secs_f32() / BLEND.as_secs_f32();
        self.from + (self.to - self.from) * part.min(1.)
    }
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
            if !waited(format!("{}.waiting", self.id), window, cx) {
                return track;
            }
            if cx.reduce_motion() {
                // Still, but not to be taken for finished.
                return track.child(fill.w_full().opacity(0.5));
            }
            let color = colors.accent_fill_color_default;
            return track.text_color(color).child(container_query(|room, _, _| {
                let (width, height) = (room.width * PART, room.height);
                let (w, h) = (f32::from(width), f32::from(height));
                let picture = format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" rx="{}"/></svg>"#,
                    h / 2.
                );
                // From before the start of the track to behind its end. GPUI leaves out what begins wholly outside.
                let cross = TimedTransformation::new(CROSS)
                    .from(Transformation::translate(point(px(1.) - width, px(0.))))
                    .to(Transformation::translate(point(room.width, px(0.))));
                div()
                    .relative()
                    .w(width)
                    .h(height)
                    .child(moving(&picture, cross))
            }));
        };

        let now = cx.background_executor().now();
        let shown = window.use_keyed_state(format!("{}.value", self.id), cx, |_, _| Shown {
            from: value,
            to: value,
            since: now,
            changes: 0,
        });
        let (from, changes) = shown.update(cx, |shown, _| {
            if shown.to != value {
                // Copying reports faster than a blend takes. Go on from what is on the screen.
                shown.from = shown.at(now);
                shown.to = value;
                shown.since = now;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_value_goes_on_from_what_is_on_the_screen() {
        let since = Instant::now();
        let shown = Shown {
            from: 0.2,
            to: 0.6,
            since,
            changes: 1,
        };
        for (part, expected) in [(0., 0.2), (0.5, 0.4), (1., 0.6), (9., 0.6)] {
            let value = shown.at(since + BLEND.mul_f32(part));
            assert!((value - expected).abs() < 0.001, "{part}: {value}");
        }
    }
}
