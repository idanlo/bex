use std::{f32::consts::TAU, time::Duration};

use gpui::{
    App, Bounds, Easing, Hsla, IntoElement, ParentElement as _, PathBuilder, Pixels, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TimedTransformation,
    Transformation, Window, canvas, div, point, prelude::FluentBuilder as _, px, turns,
};

use super::waiting::{moving, waited};
use crate::{ActiveTheme as _, ControlExt as _};

/// How long the waiting ring takes to go round twice.
const ROUND: Duration = Duration::from_millis(2800);
/// A quarter of the ring, with the round ends Windows gives it.
const QUARTER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path d="M16 2A14 14 0 0 1 30 16" fill="none" stroke="#000" stroke-width="4" stroke-linecap="round"/></svg>"##;

/// That something is going on, in a small square: a preview that is being made, a drive that starts up.
///
/// Use a [`crate::ProgressBar`] where there is a line for it. As with that, take the ring out of the tree when the work
/// ends. A ring that is scrolled out of sight costs nothing.
#[derive(IntoElement)]
pub struct ProgressRing {
    id: SharedString,
    name: SharedString,
    value: Option<f32>,
    size: Pixels,
}

impl ProgressRing {
    /// A ring for work of unknown length. Nothing shows in the first 300 ms.
    pub fn waiting(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            value: None,
            size: px(32.),
        }
    }

    /// A ring closed as far as `fraction`, from 0 to 1.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>, fraction: f32) -> Self {
        let fraction = if fraction.is_finite() { fraction } else { 0. };
        Self {
            value: Some(fraction.clamp(0., 1.)),
            ..Self::waiting(id, name)
        }
    }

    /// Side of the square, 32 px unless said otherwise. 16 fits a row or a button.
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for ProgressRing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors;
        let (color, track) = (
            colors.accent_fill_color_default,
            colors.control_alt_fill_color_quarternary,
        );
        let ring = div()
            .control(self.id.clone(), Role::ProgressIndicator, self.name)
            .flex_none()
            .size(self.size);
        let Some(value) = self.value else {
            if !waited(format!("{}.waiting", self.id), window, cx) {
                return ring;
            }
            let ring = ring.relative();
            if cx.reduce_motion() {
                let still = move |bounds, (), window: &mut Window, _: &mut App| {
                    paint_arc(bounds, 0., 0.75, color, window);
                };
                return ring.child(canvas(|_, _, _| {}, still).size_full());
            }
            // Two quarters of a circle that go round together. One keeps its speed and the other runs ahead and falls
            // behind, so that what they cover grows to half a circle and shrinks again, as in Windows.
            let round = TimedTransformation::new(ROUND).to(Transformation::rotate(turns(2.)));
            return ring.child(moving(QUARTER, color, round)).child(moving(
                QUARTER,
                color,
                round.with_easing(Easing::EaseInOut),
            ));
        };
        ring.aria_numeric_value(f64::from(value * 100.).round())
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        paint_arc(bounds, 0., 1., track, window);
                        paint_arc(bounds, 0., value, color, window);
                    },
                )
                .size_full(),
            )
            .when(value >= 1., |ring| ring.aria_description("Finished"))
    }
}

/// Paints a part of a circle inside `bounds`. `start` and `length` are parts of the whole, clockwise from the top.
fn paint_arc(bounds: Bounds<Pixels>, start: f32, length: f32, color: Hsla, window: &mut Window) {
    if length <= 0. {
        return;
    }
    let size = bounds.size.width.min(bounds.size.height);
    // WinUI: 4 px in a ring of 32.
    let thickness = (size / 8.).max(px(2.));
    let radius = (size - thickness) / 2.;
    let center = bounds.center();
    let at = |part: f32| {
        let angle = part * TAU;
        point(
            center.x + radius * angle.sin(),
            center.y - radius * angle.cos(),
        )
    };
    let mut path = PathBuilder::stroke(thickness);
    path.move_to(at(start));
    // An arc can't end where it begins, so a whole circle is made of two.
    let steps = if length > 0.5 { 2 } else { 1 };
    let length = length.min(1.);
    for step in 1..=steps {
        let to = at(start + length * step as f32 / steps as f32);
        path.arc_to(point(radius, radius), px(0.), false, true, to);
    }
    match path.build() {
        Ok(path) => window.paint_path(path, color),
        Err(error) => log::warn!("cannot draw a progress ring: {error}"),
    }
    // Round ends, as Windows has them.
    if length < 1. {
        for end in [at(start), at(start + length)] {
            let half = thickness / 2.;
            let dot = Bounds::from_corners(
                point(end.x - half, end.y - half),
                point(end.x + half, end.y + half),
            );
            window.paint_quad(gpui::fill(dot, color).corner_radii(half));
        }
    }
}
