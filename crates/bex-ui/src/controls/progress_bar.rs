use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, ElementId, IntoElement, ParentElement as _, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, relative,
};

use crate::{ActiveTheme as _, ControlExt as _, metrics};

/// How long the bar takes to follow a new value.
const BLEND: Duration = Duration::from_millis(100);
/// How long the short bar takes to cross while the length of the work is unknown.
const CROSS: Duration = Duration::from_millis(1200);
/// Work that ends sooner shows no bar, so that fast folders do not flicker.
const WAIT: Duration = Duration::from_millis(300);
/// How often the moving bar is drawn. Every frame would redraw the whole tab at the speed of the screen, for as long as
/// a slow server takes, and look no better.
const CROSS_FPS: f32 = 30.;
/// The part of the track the moving bar covers.
const PART: f32 = 1. / 3.;

/// How far an operation is, or that something is still going on.
///
/// A [`crate::Meter`] says how full something is; this says that work is being done. Take it out of the tree when the
/// work ends: the waiting bar moves, and a bar that nobody needs keeps the window drawing.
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
            return if cx.reduce_motion() {
                // Still, but not to be taken for finished.
                track.child(fill.left_0().w_full().opacity(0.5))
            } else {
                track.child(fill.w(relative(PART)).with_animations(
                    ElementId::Name(format!("{}.waiting", self.id).into()),
                    vec![
                        // One step: nothing is drawn until it is over.
                        Animation::new(WAIT).with_steps(1),
                        Animation::new(CROSS).repeat().with_max_fps(CROSS_FPS),
                    ],
                    |fill, stage, t| match stage {
                        0 => fill.opacity(0.),
                        _ => fill.left(relative(-PART + t * (1. + PART))),
                    },
                ))
            };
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
