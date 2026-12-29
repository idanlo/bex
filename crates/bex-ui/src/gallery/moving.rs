//! What moves in Bex and how long it takes, read from the constants that the code uses.

use std::time::Duration;

use gpui::{App, IntoElement, ParentElement as _, RenderOnce, Styled as _, Window, div, px};

use crate::{ActiveTheme as _, TypeExt as _, metrics, motion};

/// Each row of `docs/design/design-language.md` section 10 that has a duration, and what has none.
const ROWS: [(&str, Option<Duration>); 16] = [
    ("Menu, submenu or flyout opens or closes", None),
    ("Tooltip while another shows, or a second after it", None),
    ("Tooltip fades in", Some(motion::DURATION_TOOLTIP_IN)),
    (
        "Dialog opens with the mouse",
        Some(motion::DURATION_DIALOG_IN),
    ),
    (
        "Dialog closes with the mouse",
        Some(motion::DURATION_DIALOG_OUT),
    ),
    (
        "Operations or the first card come by themselves",
        Some(motion::DURATION_DIALOG_IN),
    ),
    (
        "Into a folder of the storage map",
        Some(motion::DURATION_DRILL),
    ),
    ("Out of it", Some(motion::DURATION_DRILL_OUT)),
    (
        "A tab makes room, the knob of a switch",
        Some(motion::DURATION_MOVE),
    ),
    ("A tab opens", Some(motion::DURATION_TAB_IN)),
    ("A tab closes", Some(motion::DURATION_TAB_OUT)),
    ("Wait before the first tooltip", Some(motion::TOOLTIP_DELAY)),
    ("Wait before a submenu", Some(motion::SUBMENU_REST)),
    ("Stop on the way into a submenu", Some(motion::SUBMENU_HOLD)),
    (
        "Wait before \u{201c}Loading\u{2026}\u{201d}",
        Some(motion::SUBMENU_NOTE),
    ),
    ("Anything opened with a key, except a tab", None),
];

#[derive(IntoElement)]
struct Table;

impl RenderOnce for Table {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_XS)
            .type_list(&theme.fonts)
            .children(ROWS.map(|(what, duration)| {
                let time = match duration {
                    Some(duration) => format!("{} ms", duration.as_millis()),
                    None => "at once".to_owned(),
                };
                div()
                    .flex()
                    .gap(metrics::SPACE_M)
                    .child(div().w(px(280.)).child(what))
                    .child(
                        div()
                            .tabular_digits()
                            .text_color(theme.colors.text_fill_color_secondary)
                            .child(time),
                    )
            }))
    }
}

pub(super) fn table() -> impl IntoElement {
    Table
}
