use std::rc::Rc;

use gpui::{
    AnyElement, App, FocusHandle, IntoElement, ParentElement as _, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

use super::{IconButton, PressHandler, Sentence};
use crate::{ActiveTheme as _, ControlExt as _, Icon, IconName, TypeExt as _, metrics};

/// How serious a message is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Severity {
    /// Good to know.
    #[default]
    Info,
    /// It worked.
    Success,
    /// Something needs attention.
    Caution,
    /// Something went wrong.
    Critical,
}

/// A line inside the window that stays until it is dealt with: "Bex closed unexpectedly. Your tabs are back."
///
/// It never covers anything: put it between the bars and the content, or into a dialog. What happened comes first, what
/// to do second; buttons say what they do.
#[derive(IntoElement)]
pub struct InfoBar {
    id: SharedString,
    severity: Severity,
    message: SharedString,
    title: Option<SharedString>,
    action: Option<AnyElement>,
    close: Option<(SharedString, PressHandler)>,
    close_stop: Option<FocusHandle>,
}

impl InfoBar {
    /// A bar with an icon and a text.
    pub fn new(
        id: impl Into<SharedString>,
        severity: Severity,
        message: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            severity,
            message: message.into(),
            title: None,
            action: None,
            close: None,
            close_stop: None,
        }
    }

    /// A few words in bold before the text.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// A [`crate::Button`] behind the text.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    /// Adds a button that closes the bar; `name` is what it is called, "Close". The owner takes the bar away. The id of
    /// the button is the bar's with `.close` behind it.
    pub fn on_close(
        mut self,
        name: impl Into<SharedString>,
        handler: impl Fn(&super::Press, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.close = Some((name.into(), Rc::new(handler)));
        self
    }

    /// Makes the button that closes it a stop for the keyboard. Keep the handle: one of `focus_handle().tab_stop(true)`.
    pub fn close_stop(mut self, handle: &FocusHandle) -> Self {
        self.close_stop = Some(handle.clone());
        self
    }
}

impl RenderOnce for InfoBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let (icon, color, fill) = match self.severity {
            Severity::Info => (
                IconName::Info,
                colors.accent_text_fill_color_primary,
                colors.card_background_fill_color_default,
            ),
            Severity::Success => (
                IconName::Done,
                colors.system_fill_color_success,
                colors.system_fill_color_success_background,
            ),
            Severity::Caution => (
                IconName::Warning,
                colors.system_fill_color_caution,
                colors.system_fill_color_caution_background,
            ),
            Severity::Critical => (
                IconName::Error,
                colors.system_fill_color_critical,
                colors.system_fill_color_critical_background,
            ),
        };
        let role = match self.severity {
            Severity::Info | Severity::Success => Role::Status,
            Severity::Caution | Severity::Critical => Role::Alert,
        };
        let name = match &self.title {
            Some(title) => format!("{title}. {}", self.message).into(),
            None => self.message.clone(),
        };
        // The icon stands beside the first line, however many there are, and in the middle of the button's height.
        let line = metrics::SMALL_BUTTON_SIZE;
        div()
            .control(self.id.clone(), role, name.clone())
            .aria_value(name)
            .flex()
            .items_start()
            .w_full()
            .gap(px(10.))
            .px(metrics::SPACE_M)
            .py(metrics::SPACE_M - metrics::SPACE_XS)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(colors.card_stroke_color_default)
            .bg(fill)
            .type_body(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(line)
                    .child(Icon::new(icon).color(color)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_wrap()
                    .min_w_0()
                    .gap_x(metrics::SPACE_M)
                    .py(px(2.))
                    .when_some(self.title, |text, title| {
                        text.child(
                            div()
                                .type_body_strong(&theme.fonts)
                                .child(Sentence::new(title)),
                        )
                    })
                    .child(div().min_w_0().child(Sentence::new(self.message))),
            )
            .when_some(self.action, |bar, action| {
                bar.child(
                    div()
                        .flex_none()
                        // As high as the line, so that a bar with a button is not higher than one without.
                        .my(-(metrics::SPACE_XS))
                        .child(action),
                )
            })
            .when_some(self.close, |bar, (name, close)| {
                let button = IconButton::new(format!("{}.close", self.id), IconName::Close, name);
                bar.child(
                    match &self.close_stop {
                        Some(stop) => button.track_focus(stop),
                        None => button,
                    }
                    .size(line, line)
                    .on_press(move |press, window, cx| close(press, window, cx)),
                )
            })
    }
}
