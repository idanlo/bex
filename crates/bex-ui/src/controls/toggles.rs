//! Check box and switch: two looks for on and off.

use std::rc::Rc;

use gpui::{
    Animation, AnimationExt as _, App, ElementId, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Toggled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    ActiveTheme as _, Colors, ControlExt as _, FocusExt as _, Icon, IconName, TypeExt as _,
    focus_ring_shadows, metrics, motion,
};

use super::{CHOICE, ShowAs, reachable, room_for_ring};

type ChangeHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The fills of a check box, a radio button and a switch. WinUI has the same ones for all three.
pub(super) struct Fills {
    pub(super) rest: Hsla,
    pub(super) hover: Hsla,
    pub(super) pressed: Hsla,
    pub(super) border: Hsla,
}

impl Fills {
    pub(super) fn of(on: bool, disabled: bool, colors: &Colors) -> Self {
        let none = colors.subtle_fill_color_transparent;
        let all = |fill: Hsla, border: Hsla| Self {
            rest: fill,
            hover: fill,
            pressed: fill,
            border,
        };
        match (disabled, on) {
            (true, true) => all(colors.accent_fill_color_disabled, none),
            (true, false) => all(none, colors.control_strong_stroke_color_disabled),
            (false, true) => Self {
                rest: colors.accent_fill_color_default,
                hover: colors.accent_fill_color_secondary,
                pressed: colors.accent_fill_color_tertiary,
                border: none,
            },
            (false, false) => Self {
                rest: colors.control_alt_fill_color_secondary,
                hover: colors.control_alt_fill_color_tertiary,
                pressed: colors.control_alt_fill_color_quarternary,
                border: colors.control_strong_stroke_color_default,
            },
        }
    }

    /// The fill of a control that is drawn in one state for the gallery.
    pub(super) fn shown(&self, state: ShowAs) -> Hsla {
        match state {
            ShowAs::Hovered => self.hover,
            ShowAs::Pressed => self.pressed,
            ShowAs::Live | ShowAs::Focused => self.rest,
        }
    }
}

/// A choice that takes effect with the rest of a dialog: "Do this for all conflicts".
///
/// The owner keeps the value and passes it in again; the check box says what it should become.
#[derive(IntoElement)]
pub struct Checkbox {
    id: SharedString,
    name: SharedString,
    value: Toggled,
    disabled: bool,
    show_name: bool,
    show_as: ShowAs,
    focus_handle: Option<FocusHandle>,
    on_change: Option<ChangeHandler>,
}

impl Checkbox {
    /// A check box with its text beside it.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            value: checked.into(),
            disabled: false,
            show_name: true,
            show_as: ShowAs::Live,
            focus_handle: None,
            on_change: None,
        }
    }

    /// Shows a dash: some of what this box stands for is chosen and some is not. Using it chooses all.
    pub fn mixed(mut self, mixed: bool) -> Self {
        if mixed {
            self.value = Toggled::Mixed;
        }
        self
    }

    /// Leaves the text out, for a row that shows it in another place. Accessibility tools still get it.
    pub fn without_name(mut self) -> Self {
        self.show_name = false;
        self
    }

    /// Greys it out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lets the keyboard reach it through `handle`.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Draws one state for the gallery.
    pub fn show_as(mut self, state: ShowAs) -> Self {
        self.show_as = state;
        self
    }

    /// Called with what the value should become: a click on the box or its text, Space, and Enter outside a dialog.
    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let on = self.value != Toggled::False;
        let next = self.value != Toggled::True;
        let group = SharedString::from(format!("{}.group", self.id));
        let focus_handle = reachable(self.focus_handle, self.disabled, window);
        let fills = Fills::of(on, self.disabled, &colors);
        let glyph = if self.disabled {
            colors.text_on_accent_fill_color_disabled
        } else {
            colors.text_on_accent_fill_color_primary
        };
        let glyph_pressed = colors.text_on_accent_fill_color_secondary;
        let square = div()
            .id("box")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(metrics::CHECKBOX_SIZE)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(fills.border)
            .bg(fills.shown(self.show_as))
            .text_color(if self.show_as == ShowAs::Pressed {
                glyph_pressed
            } else {
                glyph
            })
            .when(!self.disabled, |square| {
                square
                    .group_hover(group.clone(), |style| style.bg(fills.hover))
                    .group_active(group.clone(), |style| {
                        style.bg(fills.pressed).text_color(glyph_pressed)
                    })
            })
            .map(|square| match self.value {
                Toggled::False => square,
                Toggled::True => square.child(Icon::new(IconName::Check).size(px(12.))),
                Toggled::Mixed => square.child(div().w(px(8.)).h(px(1.)).bg(glyph)),
            });

        let line = div()
            .control(self.id, Role::CheckBox, self.name.clone())
            .aria_toggled(self.value)
            .key_context(CHOICE)
            .group(group)
            .flex()
            .flex_none()
            .items_center()
            .gap(metrics::SPACE_S)
            .map(room_for_ring)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .type_body(&theme.fonts)
            .text_color(if self.disabled {
                colors.text_fill_color_disabled
            } else {
                colors.text_fill_color_primary
            })
            .when(self.disabled, |line| line.aria_disabled(true))
            .when_some(focus_handle, |line, handle| line.track_focus(&handle))
            .focus_ring(&theme)
            .when(self.show_as == ShowAs::Focused, |line| {
                line.shadow(focus_ring_shadows(&theme))
            })
            .child(square)
            .when(self.show_name, |line| line.child(self.name))
            .when_some(
                self.on_change.filter(|_| !self.disabled),
                |line, on_change| line.on_click(move |_, window, cx| on_change(next, window, cx)),
            );
        // In a column this wrapper is as wide as the column. The box and its text, which take the click and the ring, are
        // not.
        div().flex().flex_none().child(line)
    }
}

/// A setting that takes effect at once: "Show hidden items".
///
/// The owner keeps the value and passes it in again. The text and its explanation stand beside the switch, in the
/// row of the settings page, so the switch itself shows only on and off.
#[derive(IntoElement)]
pub struct Switch {
    id: SharedString,
    name: SharedString,
    on: bool,
    disabled: bool,
    show_as: ShowAs,
    focus_handle: Option<FocusHandle>,
    on_change: Option<ChangeHandler>,
}

/// What the knob did last, to slide it from there.
struct Knob {
    on: bool,
    changes: usize,
    slides: bool,
}

impl Switch {
    /// A switch. `name` is the setting it belongs to; it is not drawn.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>, on: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            on,
            disabled: false,
            show_as: ShowAs::Live,
            focus_handle: None,
            on_change: None,
        }
    }

    /// Greys it out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lets the keyboard reach it through `handle`.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Draws one state for the gallery.
    pub fn show_as(mut self, state: ShowAs) -> Self {
        self.show_as = state;
        self
    }

    /// Called with what the value should become.
    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let on = self.on;
        let focus_handle = reachable(self.focus_handle, self.disabled, window);
        let knob = window.use_keyed_state(
            SharedString::from(format!("{}.knob", self.id)),
            cx,
            |_, _| Knob {
                on,
                changes: 0,
                slides: false,
            },
        );
        let (changes, slides) = knob.update(cx, |knob, _| {
            if knob.on != on {
                knob.on = on;
                knob.changes += 1;
                // Nothing moves in answer to a key press.
                knob.slides = !window.last_input_was_keyboard();
            }
            (knob.changes, knob.slides)
        });

        let fills = Fills::of(on, self.disabled, &colors);
        let knob_color = match (self.disabled, on) {
            (true, true) => colors.text_on_accent_fill_color_disabled,
            (true, false) => colors.text_fill_color_disabled,
            (false, true) => colors.text_on_accent_fill_color_primary,
            (false, false) => colors.text_fill_color_secondary,
        };
        // Both ends keep the knob the same distance from the edge, 4 px with the border.
        let (off_at, on_at) = (
            px(3.),
            metrics::SWITCH_WIDTH - metrics::SWITCH_KNOB - px(5.),
        );
        let (from, to) = if on { (off_at, on_at) } else { (on_at, off_at) };
        let group = SharedString::from(format!("{}.group", self.id));
        let live = !self.disabled && self.show_as == ShowAs::Live;
        // WinUI's sizes: the knob grows under the pointer and stretches when pressed, away from the edge it is at.
        fn grown<S: Styled>(knob: S, width: f32, on: bool) -> S {
            let more = px(width) - metrics::SWITCH_KNOB;
            knob.w(px(width))
                .h(px(14.))
                .top(px(2.))
                .ml(if on { px(1.) - more } else { px(-1.) })
        }
        let circle = div()
            .id("knob")
            .absolute()
            .top(px(3.))
            .size(metrics::SWITCH_KNOB)
            .rounded_full()
            .bg(knob_color)
            .map(|knob| match self.show_as {
                ShowAs::Hovered => grown(knob, 14., on),
                ShowAs::Pressed => grown(knob, 17., on),
                ShowAs::Live | ShowAs::Focused => knob,
            })
            .when(live, |knob| {
                knob.group_hover(group.clone(), |style| grown(style, 14., on))
                    .group_active(group.clone(), |style| grown(style, 17., on))
            });
        let circle = if slides {
            circle
                .with_animation(
                    ElementId::NamedInteger("switch.knob".into(), changes as u64),
                    Animation::new(motion::DURATION_MOVE).with_easing(motion::ease_out),
                    move |circle, t| circle.left(from + (to - from) * t),
                )
                .into_any_element()
        } else {
            circle.left(to).into_any_element()
        };

        div()
            .control(self.id, Role::Switch, self.name)
            .aria_toggled(Toggled::from(on))
            .key_context(CHOICE)
            .group(group)
            .relative()
            .flex_none()
            .w(metrics::SWITCH_WIDTH)
            .h(metrics::SWITCH_HEIGHT)
            .rounded(metrics::SWITCH_HEIGHT / 2.)
            .border_1()
            .border_color(fills.border)
            .bg(fills.shown(self.show_as))
            .when(!self.disabled, |switch| {
                switch
                    .hover(|style| style.bg(fills.hover))
                    .active(|style| style.bg(fills.pressed))
            })
            .when(self.disabled, |switch| switch.aria_disabled(true))
            .when_some(focus_handle, |switch, handle| switch.track_focus(&handle))
            .focus_ring(&theme)
            .when(self.show_as == ShowAs::Focused, |switch| {
                switch.shadow(focus_ring_shadows(&theme))
            })
            .child(circle)
            .when_some(
                self.on_change.filter(|_| !self.disabled),
                |switch, on_change| {
                    switch.on_click(move |_, window, cx| on_change(!on, window, cx))
                },
            )
    }
}
