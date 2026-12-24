use gpui::{
    App, IntoElement, ParentElement as _, Pixels, RenderOnce, Styled as _, Window, div, relative,
};

use crate::{ActiveTheme as _, metrics};

/// How full something is: a thin bar with an accent fill.
///
/// Decoration: say the amount in words next to it, and in the accessible name of the control around it.
#[derive(IntoElement)]
pub struct Meter {
    fraction: f32,
    height: Pixels,
    critical: bool,
}

impl Meter {
    /// A meter filled to `fraction`, from 0 to 1.
    pub fn new(fraction: f32) -> Self {
        Self {
            fraction: if fraction.is_finite() {
                fraction.clamp(0., 1.)
            } else {
                0.
            },
            height: metrics::METER_HEIGHT,
            critical: false,
        }
    }

    /// Changes the height; [`metrics::METER_HEIGHT_LARGE`] is the only other size the design has.
    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    /// Turns the fill to the critical colour, for a drive that is 90% full or more.
    pub fn critical(mut self, critical: bool) -> Self {
        self.critical = critical;
        self
    }
}

impl RenderOnce for Meter {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors;
        let radius = self.height / 2.;
        div()
            .w_full()
            .h(self.height)
            .rounded(radius)
            .bg(colors.control_alt_fill_color_quarternary)
            .child(
                div()
                    .h_full()
                    .w(relative(self.fraction))
                    .rounded(radius)
                    .bg(if self.critical {
                        colors.system_fill_color_critical
                    } else {
                        colors.accent_fill_color_default
                    }),
            )
    }
}
