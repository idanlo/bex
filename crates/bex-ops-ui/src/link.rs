//! A word that does something, in the accent colour: "Undo", "Choose…".

use std::rc::Rc;

use bex_ui::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, Label, Press, TypeExt as _, metrics,
};
use gpui::{
    App, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};

type OnPress = Rc<dyn Fn(&Press, &mut Window, &mut App)>;

/// The hyperlink button of WinUI at the size of the text around it: no frame at rest, a faint one under the pointer.
#[derive(IntoElement)]
pub(crate) struct Link {
    id: SharedString,
    text: SharedString,
    name: Option<SharedString>,
    focus: Option<FocusHandle>,
    on_press: OnPress,
}

impl Link {
    pub fn new(
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        on_press: impl Fn(&Press, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            name: None,
            focus: None,
            on_press: Rc::new(on_press),
        }
    }

    /// What a screen reader says, when the word alone is not enough: "Undo move of 12 items".
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }
}

impl RenderOnce for Link {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let on_press = self.on_press;
        div()
            .control(
                self.id,
                Role::Button,
                self.name.unwrap_or_else(|| self.text.clone()),
            )
            .flex_none()
            .type_list(&theme.fonts)
            .px(metrics::SPACE_XS)
            // The word stands where text would; only its frame reaches further out.
            .mx(-metrics::SPACE_XS)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(colors.accent_text_fill_color_primary)
            .hover(|style| style.bg(colors.subtle_fill_color_secondary))
            .active(|style| {
                style
                    .bg(colors.subtle_fill_color_tertiary)
                    .text_color(colors.accent_text_fill_color_tertiary)
            })
            .when_some(self.focus, |link, focus| link.track_focus(&focus))
            .focus_ring(&theme)
            .keep_focus_on_click()
            .child(Label::new(self.text))
            .on_click(move |event, window, cx| {
                on_press(
                    &Press {
                        event: event.clone(),
                        bounds: Default::default(),
                    },
                    window,
                    cx,
                );
            })
    }
}
