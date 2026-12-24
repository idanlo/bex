//! Minimize, maximize and close.
//!
//! Bex draws the buttons and Windows operates them. Each is marked with a [`WindowControlArea`], so Windows knows what is
//! under the pointer: it shows the snap layouts over Maximize and performs the click itself.

use bex_ui::{ActiveTheme as _, ControlExt as _, Icon, IconName, metrics};
use gpui::{
    App, ClickEvent, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Render, Role, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    WindowControlArea, div,
};

use crate::Workbench;

/// How much of the title bar the buttons take. Nothing in full screen, where they are hidden.
pub(crate) fn width(window: &Window) -> Pixels {
    if window.is_fullscreen() {
        Pixels::ZERO
    } else {
        metrics::CAPTION_BUTTON_WIDTH * 3.
    }
}

/// The view.
pub(crate) struct CaptionButtons {
    _subscriptions: [Subscription; 2],
}

impl CaptionButtons {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _subscriptions: [
                // Grey while another window is in front.
                cx.observe_window_activation(window, |_, _, cx| cx.notify()),
                // Maximize turns into Restore.
                cx.observe_window_bounds(window, |_, _, cx| cx.notify()),
            ],
        }
    }
}

impl Render for CaptionButtons {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let maximized = window.is_maximized();
        let glyph = if window.is_window_active() {
            colors.text_fill_color_primary
        } else {
            colors.text_fill_color_disabled
        };
        let button = |id: &'static str, name: &'static str, icon: IconName, area| {
            div()
                .control(id, Role::Button, name)
                // Hides the drag area of the title bar, which lies below.
                .occlude()
                .window_control_area(area)
                .flex()
                .items_center()
                .justify_center()
                .w(metrics::CAPTION_BUTTON_WIDTH)
                .h(metrics::TITLEBAR_HEIGHT)
                .text_color(glyph)
                .child(Icon::new(icon))
        };
        let subtle = |button: gpui::Stateful<gpui::Div>| {
            button
                .hover(|style| {
                    style
                        .bg(colors.subtle_fill_color_secondary)
                        .text_color(colors.text_fill_color_primary)
                })
                .active(|style| {
                    style
                        .bg(colors.subtle_fill_color_tertiary)
                        .text_color(colors.text_fill_color_secondary)
                })
        };
        // A click with the mouse is Windows' business. These run for accessibility tools, which press the button without
        // a mouse; doing it for both would maximize and restore at once.
        let on_invoke = |act: fn(&mut Window, &mut App)| {
            move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                if matches!(event, ClickEvent::Keyboard(_)) {
                    act(window, cx);
                }
            }
        };

        div()
            .flex()
            .child(
                subtle(button(
                    "caption.minimize",
                    "Minimize",
                    IconName::Minimize,
                    WindowControlArea::Min,
                ))
                .on_click(on_invoke(|window, _| window.minimize_window())),
            )
            .child(
                subtle(if maximized {
                    button(
                        "caption.maximize",
                        "Restore",
                        IconName::Restore,
                        WindowControlArea::Max,
                    )
                } else {
                    button(
                        "caption.maximize",
                        "Maximize",
                        IconName::Maximize,
                        WindowControlArea::Max,
                    )
                })
                .on_click(on_invoke(|window, _| window.zoom_window())),
            )
            .child(
                button(
                    "caption.close",
                    "Close",
                    IconName::Close,
                    WindowControlArea::Close,
                )
                .hover(|style| {
                    style
                        .bg(colors.bex_caption_close_fill)
                        .text_color(gpui::white())
                })
                .active(|style| {
                    style
                        .bg(colors.bex_caption_close_fill.opacity(0.9))
                        .text_color(gpui::white())
                })
                .on_click(on_invoke(Workbench::close_window)),
            )
    }
}
