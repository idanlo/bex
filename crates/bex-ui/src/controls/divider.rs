use gpui::{App, IntoElement, Pixels, RenderOnce, Styled as _, Window, div};

use crate::{ActiveTheme as _, metrics};

/// A hairline between two things. Decoration: it is not in the accessibility tree.
#[derive(IntoElement)]
pub struct Divider {
    vertical: bool,
    length: Option<Pixels>,
}

impl Divider {
    /// A line from top to bottom, between things side by side.
    pub fn vertical() -> Self {
        Self {
            vertical: true,
            length: None,
        }
    }

    /// A line from left to right, between things above each other.
    pub fn horizontal() -> Self {
        Self {
            vertical: false,
            length: None,
        }
    }

    /// Gives the line a fixed length. Otherwise it fills its parent.
    pub fn length(mut self, length: Pixels) -> Self {
        self.length = Some(length);
        self
    }
}

impl RenderOnce for Divider {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let line = div()
            .flex_none()
            .bg(cx.theme().colors.divider_stroke_color_default);
        match (self.vertical, self.length) {
            (true, Some(length)) => line.w(metrics::STROKE_WIDTH).h(length),
            (true, None) => line.w(metrics::STROKE_WIDTH).h_full(),
            (false, Some(length)) => line.h(metrics::STROKE_WIDTH).w(length),
            (false, None) => line.h(metrics::STROKE_WIDTH).w_full(),
        }
    }
}
