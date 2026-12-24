use gpui::{
    App, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div, px,
};

use crate::{ActiveTheme as _, TypeExt as _, metrics};

/// What the colour of a [`Badge`] says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    /// Something new or going on.
    #[default]
    Accent,
    /// Just a number.
    Neutral,
    /// Something went wrong.
    Critical,
}

/// A small pill with a number or a word, on or beside something else: how many files are dragged, how many failed.
///
/// It has no id and no role: the name of the control it belongs to says the number too.
#[derive(IntoElement)]
pub struct Badge {
    text: SharedString,
    tone: BadgeTone,
}

impl Badge {
    /// A pill with a text.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            tone: BadgeTone::Accent,
        }
    }

    /// A pill with a number: "1,111".
    pub fn count(count: usize) -> Self {
        let digits = count.to_string();
        let mut text = String::with_capacity(digits.len() + digits.len() / 3);
        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                text.push(',');
            }
            text.push(digit);
        }
        Self::new(text)
    }

    /// Its colour.
    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let (fill, text) = match self.tone {
            BadgeTone::Accent => (
                colors.accent_fill_color_default,
                colors.text_on_accent_fill_color_primary,
            ),
            BadgeTone::Neutral => (
                colors.system_fill_color_neutral,
                colors.text_fill_color_inverse,
            ),
            BadgeTone::Critical => (
                colors.system_fill_color_critical,
                colors.text_fill_color_inverse,
            ),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(metrics::BADGE_HEIGHT)
            .min_w(metrics::BADGE_HEIGHT)
            .px(px(6.))
            .rounded(metrics::BADGE_HEIGHT / 2.)
            .bg(fill)
            .type_list(&theme.fonts)
            .tabular_digits()
            .text_color(text)
            .whitespace_nowrap()
            .child(self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_numbers_are_grouped() {
        for (count, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(Badge::count(count).text.as_ref(), text);
        }
    }
}
