use std::rc::Rc;

use gpui::{
    App, BoxShadow, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Window, black,
    div, prelude::FluentBuilder as _, px, white,
};

use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Fonts,
    Label, ThemeMode, TypeExt as _, focus_ring_shadows, metrics,
    typography::{body_text_width, with_shortcut},
};

use super::{Press, PressHandler, ShowAs, TooltipExt as _, TooltipPlacement, reachable};

/// Space beside the text.
const PADDING: Pixels = px(11.);

/// A push button with a text: dialogs, settings, messages in an empty list.
#[derive(IntoElement)]
pub struct Button {
    id: SharedString,
    text: SharedString,
    accent: bool,
    disabled: bool,
    fill_width: bool,
    keeps_focus: bool,
    show_as: ShowAs,
    focus_handle: Option<FocusHandle>,
    description: Option<SharedString>,
    shortcut: Option<SharedString>,
    on_press: Option<PressHandler>,
}

impl Button {
    /// A standard button. The text is a verb: what happens when it is pressed.
    pub fn new(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            accent: false,
            disabled: false,
            fill_width: false,
            keeps_focus: false,
            show_as: ShowAs::Live,
            focus_handle: None,
            description: None,
            shortcut: None,
            on_press: None,
        }
    }

    /// Fills the button with the accent colour. At most one in a dialog or a view: the main action.
    pub fn accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }

    /// Greys the button out. A button that has the keyboard keeps it until the person moves on: otherwise Tab would
    /// start again at the beginning of the window.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Shares the width equally with its neighbours, as dialog buttons do.
    pub fn fill_width(mut self) -> Self {
        self.fill_width = true;
        self
    }

    /// Leaves the keyboard where it is when the button is clicked. See [`FocusExt::keep_focus_on_click`].
    pub fn keep_focus_on_click(mut self) -> Self {
        self.keeps_focus = true;
        self
    }

    /// Lets the keyboard reach the button through `handle`.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// What a screen reader says after the text of the button, for one that needs the sentence beside it.
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// The keys that do the same, as they are written on the keyboard: "Alt+E". They are in the tooltip, which a button
    /// without them doesn't have.
    pub fn shortcut(mut self, shortcut: Option<impl Into<SharedString>>) -> Self {
        self.shortcut = shortcut.map(Into::into);
        self
    }

    /// Draws one state for the gallery.
    pub fn show_as(mut self, state: ShowAs) -> Self {
        self.show_as = state;
        self
    }

    /// How wide the button has to be for all of its text.
    pub fn natural_width(&self, fonts: &Fonts, window: &Window) -> Pixels {
        // One pixel more, or rounding cuts the last letter.
        body_text_width(&self.text, fonts, window) + (PADDING + metrics::STROKE_WIDTH) * 2. + px(1.)
    }

    /// What the button does.
    pub fn on_press(mut self, handler: impl Fn(&Press, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let probe = BoundsProbe::new();
        let focus_handle = reachable(self.focus_handle, self.disabled, window);
        let (rest, hover, pressed, disabled) = if self.accent {
            (
                colors.accent_fill_color_default,
                colors.accent_fill_color_secondary,
                colors.accent_fill_color_tertiary,
                colors.accent_fill_color_disabled,
            )
        } else {
            (
                colors.control_fill_color_default,
                colors.control_fill_color_secondary,
                colors.control_fill_color_tertiary,
                colors.control_fill_color_disabled,
            )
        };
        let (text, text_pressed, text_disabled) = if self.accent {
            (
                colors.text_on_accent_fill_color_primary,
                colors.text_on_accent_fill_color_secondary,
                colors.text_on_accent_fill_color_disabled,
            )
        } else {
            (
                colors.text_fill_color_primary,
                colors.text_fill_color_secondary,
                colors.text_fill_color_disabled,
            )
        };
        let border = match (self.accent, self.disabled) {
            (true, true) => colors.accent_fill_color_disabled.opacity(0.),
            (true, false) => colors.control_stroke_color_on_accent_default,
            (false, _) => colors.control_stroke_color_default,
        };
        // WinUI's button border is a gradient: one edge is stronger, which reads as light from above. The
        // difference between the two stroke colours is painted as a one pixel inset shadow under the border.
        let edge = match (self.accent, theme.mode) {
            (true, ThemeMode::Light) => (px(-1.), black().opacity(0.40)),
            (true, ThemeMode::Dark) => (px(-1.), black().opacity(0.137)),
            (false, ThemeMode::Light) => (px(-1.), black().opacity(0.108)),
            (false, ThemeMode::Dark) => (px(1.), white().opacity(0.025)),
        };
        let edge = vec![BoxShadow::new(px(0.), edge.0, edge.1).inset()];

        let tooltip = (self.shortcut.as_deref()).map(|keys| with_shortcut(&self.text, Some(keys)));

        div()
            .control(self.id.clone(), Role::Button, self.text.clone())
            .flex()
            .items_center()
            .justify_center()
            .h(theme.sizes.control_height)
            .px(PADDING)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(border)
            .type_body(&theme.fonts)
            .map(|button| {
                if self.fill_width {
                    button.flex_1().min_w_0()
                } else {
                    button.flex_none()
                }
            })
            .map(|button| {
                if self.disabled {
                    button
                        .bg(disabled)
                        .text_color(text_disabled)
                        .aria_disabled(true)
                } else {
                    button
                        .bg(rest)
                        .text_color(text)
                        .shadow(edge)
                        .hover(|style| style.bg(hover))
                        .active(|style| style.bg(pressed).text_color(text_pressed))
                }
            })
            .when_some(self.description, |button, text| {
                button.aria_description(text)
            })
            .when_some(self.shortcut, |button, keys| button.aria_keyshortcuts(keys))
            .when_some(tooltip, |button, text| {
                button.tooltip_text(self.id, text, TooltipPlacement::Above)
            })
            .when_some(focus_handle, |button, handle| button.track_focus(&handle))
            .when(self.keeps_focus, |button| button.keep_focus_on_click())
            .focus_ring(&theme)
            .map(|button| match self.show_as {
                ShowAs::Live => button,
                ShowAs::Hovered => button.bg(hover),
                ShowAs::Pressed => button.bg(pressed).text_color(text_pressed),
                ShowAs::Focused => button.shadow(focus_ring_shadows(&theme)),
            })
            .child(Label::new(self.text))
            .probe_bounds(&probe)
            .when_some(
                self.on_press.filter(|_| !self.disabled),
                |button, on_press| {
                    button.on_click(move |event, window, cx| {
                        let press = Press {
                            event: event.clone(),
                            // The probe is inside the border.
                            bounds: probe.bounds().dilate(metrics::STROKE_WIDTH),
                        };
                        on_press(&press, window, cx);
                    })
                },
            )
    }
}
