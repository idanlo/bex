use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};

use super::{Button, Scrollbar, lines::lines_from_left, name_from_left};
use crate::{ActiveTheme as _, ControlExt as _, TypeExt as _, metrics};

/// The look of a dialog: a title, a message, what the person fills in, and a row of buttons.
///
/// To ask something, use `show_dialog` of `bex-workbench`. It draws this frame over the dimmed window, keeps the
/// keyboard inside it, answers Enter and Esc, and gives the keyboard back. Use the frame directly only for a dialog that
/// needs more than that, and put it on the overlay stack yourself.
///
/// ```
/// use bex_ui::{Button, DialogFrame};
/// use gpui::{IntoElement, ParentElement as _};
///
/// fn question() -> impl IntoElement {
///     DialogFrame::new("dialog.delete", "Delete these 3 items permanently?")
///         .message("You can't undo this.")
///         .button(Button::new("dialog.primary", "Delete permanently").accent(true))
///         .button(Button::new("dialog.cancel", "Cancel"))
/// }
/// ```
///
/// Children go under the message. When the window is too low for all of it, the message and the children scroll while the
/// title and the buttons stay.
#[derive(IntoElement)]
pub struct DialogFrame {
    id: SharedString,
    title: SharedString,
    message: Option<SharedString>,
    wide: bool,
    children: Vec<AnyElement>,
    buttons: Vec<Button>,
}

impl DialogFrame {
    /// A dialog without buttons. `id` is its automation id.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            message: None,
            wide: false,
            children: Vec::new(),
            buttons: Vec::new(),
        }
    }

    /// The text under the title.
    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// Makes it [`metrics::DIALOG_WIDE_WIDTH`] wide, for a table.
    pub fn wide(mut self, wide: bool) -> Self {
        self.wide = wide;
        self
    }

    /// Adds a button at the end of the row. The main action comes first and is the only accent button; Cancel is last.
    ///
    /// They share the width equally. A single one takes the right half, as in Windows.
    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button);
        self
    }
}

impl ParentElement for DialogFrame {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for DialogFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let scroll = window
            .use_keyed_state(
                SharedString::from(format!("{}.scroll", self.id)),
                cx,
                |_, _| ScrollHandle::new(),
            )
            .read(cx)
            .clone();
        let room = window.viewport_size() - {
            let margin = metrics::OVERLAY_WINDOW_MARGIN * 2.;
            gpui::size(margin, margin)
        };
        let has_body = self.message.is_some() || !self.children.is_empty();
        let single = self.buttons.len() == 1;
        // They share the width of the dialog, which a short sentence doesn't make wide enough for their names.
        let count = self.buttons.len() as f32;
        let min_width = metrics::DIALOG_MIN_WIDTH.max(
            metrics::DIALOG_BUTTON_MIN_WIDTH * count
                + metrics::SPACE_S * (count - 1.)
                + metrics::SPACE_XL * 2.,
        );
        let scrolls = scroll.max_offset().y > gpui::px(0.);

        div()
            .control(self.id.clone(), Role::Dialog, self.title.clone())
            .when_some(self.message.clone(), |dialog, message| {
                dialog.aria_description(message)
            })
            .flex()
            .flex_col()
            .max_h(room.height)
            .map(|dialog| {
                if self.wide {
                    dialog.w(metrics::DIALOG_WIDE_WIDTH.min(room.width))
                } else {
                    dialog
                        .min_w(min_width.min(room.width))
                        .max_w(metrics::DIALOG_MAX_WIDTH.min(room.width))
                }
            })
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_base)
            .border_1()
            .border_color(colors.surface_stroke_color_default)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .pt(metrics::SPACE_XL)
                    // GPUI clips to rectangles, so the inner surface follows the dialog's corners itself.
                    .rounded_t(metrics::OVERLAY_CORNER_RADIUS - metrics::STROKE_WIDTH)
                    .when(self.buttons.is_empty(), |body| {
                        body.rounded_b(metrics::OVERLAY_CORNER_RADIUS - metrics::STROKE_WIDTH)
                    })
                    .bg(colors.solid_background_fill_color_quarternary)
                    .child(
                        div()
                            .flex_none()
                            .px(metrics::SPACE_XL)
                            .pb(if has_body {
                                metrics::SPACE_M
                            } else {
                                metrics::SPACE_XL
                            })
                            .type_subtitle(&theme.fonts)
                            .child(name_from_left(self.title)),
                    )
                    .when(has_body, |body| {
                        body.child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .min_h_0()
                                .child(
                                    div()
                                        .id("dialog.body")
                                        .flex()
                                        .flex_col()
                                        .gap(metrics::SPACE_M)
                                        .px(metrics::SPACE_XL)
                                        .pb(metrics::SPACE_XL)
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .type_body(&theme.fonts)
                                        .when_some(self.message, |body, message| {
                                            body.child(
                                                div().flex_none().child(lines_from_left(message)),
                                            )
                                        })
                                        .children(self.children),
                                )
                                .child(Scrollbar::vertical("dialog.scroll", &scroll)),
                        )
                    }),
            )
            .when(!self.buttons.is_empty(), |dialog| {
                dialog.child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(metrics::SPACE_S)
                        .p(metrics::SPACE_XL)
                        .border_t_1()
                        .border_color(if scrolls {
                            colors.divider_stroke_color_default
                        } else {
                            colors.card_stroke_color_default
                        })
                        .when(single, |row| row.child(div().flex_1()))
                        .children(self.buttons.into_iter().map(|button| {
                            div().flex().flex_1().min_w_0().child(button.fill_width())
                        })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Entity, Render, TestAppContext, VisualTestContext, px, size};

    use super::*;
    use crate::{Theme, ThemeChoice};

    struct Host {
        lines: usize,
        buttons: usize,
        wide: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let names = ["primary", "secondary", "cancel"];
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    names.iter().take(self.buttons).fold(
                        DialogFrame::new("dialog.test", "Title")
                            .message("Message")
                            .wide(self.wide)
                            .children((0..self.lines).map(|_| div().flex_none().h(px(20.)))),
                        |dialog, name| dialog.button(Button::new(*name, *name)),
                    ),
                )
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        while cx.platform_window().simulate_scheduled_frame() {
            cx.run_until_parked();
        }
    }

    fn show(cx: &mut TestAppContext, host: Host) -> (Entity<Host>, VisualTestContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|_, _| Host { ..host });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(700.), px(400.)));
        settle(&mut cx);
        let host = window.root(&mut cx).expect("the window is open");
        (host, cx)
    }

    #[gpui::test]
    fn buttons_share_the_width(cx: &mut TestAppContext) {
        let (host, mut cx) = show(
            cx,
            Host {
                lines: 1,
                buttons: 3,
                wide: true,
            },
        );
        let dialog = cx.debug_bounds("dialog.test").expect("the dialog");
        assert_eq!(dialog.size.width, px(680.));
        let widths = ["primary", "secondary", "cancel"]
            .map(|name| cx.debug_bounds(name).expect("a button").size.width);
        assert!(
            widths
                .iter()
                .all(|width| (*width - widths[0]).abs() < px(1.))
        );

        // One button alone is on the right.
        cx.update(|_, cx| {
            host.update(cx, |host, cx| {
                host.buttons = 1;
                host.wide = false;
                cx.notify();
            });
        });
        settle(&mut cx);
        let dialog = cx.debug_bounds("dialog.test").expect("the dialog");
        let button = cx.debug_bounds("primary").expect("the button");
        assert_eq!(dialog.size.width, px(320.));
        assert!(button.left() > dialog.center().x);
    }

    #[gpui::test]
    fn a_long_one_scrolls_between_its_title_and_its_buttons(cx: &mut TestAppContext) {
        let (_, mut cx) = show(
            cx,
            Host {
                lines: 100,
                buttons: 2,
                wide: false,
            },
        );
        let dialog = cx.debug_bounds("dialog.test").expect("the dialog");
        assert_eq!(dialog.size.height, px(384.));
        let button = cx.debug_bounds("secondary").expect("the button");
        assert!(button.bottom() < dialog.bottom());
        assert!(cx.debug_bounds("dialog.scroll").is_some());
    }
}
