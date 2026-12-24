use std::rc::Rc;

use gpui::{
    App, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    RenderOnce, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Toggled, Window,
    div, prelude::FluentBuilder as _, px,
};

use super::{ShowAs, reachable, room_for_ring};
use crate::{
    ActiveTheme as _, ControlExt as _, FocusExt as _, TypeExt as _, focus_ring_shadows, metrics,
};

type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// One of a few choices, all of them on the screen: "Along the top" or "Down the side".
///
/// The owner keeps the choice and passes it in again. For the keyboard the group is one stop: Tab goes to the chosen
/// one, and the arrows choose the next or the previous one, as in Windows.
///
/// ```
/// use bex_ui::RadioGroup;
/// use gpui::{FocusHandle, IntoElement};
///
/// fn tabs(side: bool, focus: &FocusHandle) -> impl IntoElement {
///     RadioGroup::new("settings.tabs", "Tabs", Some(usize::from(side)))
///         .option("settings.tabs.top", "Along the top")
///         .option("settings.tabs.side", "Down the side")
///         .track_focus(focus)
///         .on_select(|index, _, _| println!("{index}"))
/// }
/// ```
#[derive(IntoElement)]
pub struct RadioGroup {
    id: SharedString,
    name: SharedString,
    selected: Option<usize>,
    options: Vec<(SharedString, SharedString, ShowAs)>,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    on_select: Option<SelectHandler>,
}

impl RadioGroup {
    /// A group without choices. `name` says what is chosen: "Tabs".
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        selected: Option<usize>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            selected,
            options: Vec::new(),
            disabled: false,
            focus_handle: None,
            on_select: None,
        }
    }

    /// Adds a choice below the others.
    pub fn option(self, id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        self.option_as(id, name, ShowAs::Live)
    }

    /// Adds a choice drawn in one state, for the gallery.
    pub fn option_as(
        mut self,
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        state: ShowAs,
    ) -> Self {
        self.options.push((id.into(), name.into(), state));
        self
    }

    /// Greys all of them out.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lets the keyboard reach the group through `handle`.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Called with the place of the new choice, counted from 0.
    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for RadioGroup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let focus_handle = reachable(self.focus_handle, self.disabled, window);
        let (count, selected) = (self.options.len(), self.selected);
        let on_select = self.on_select.filter(|_| !self.disabled);
        let on_key = on_select.clone().map(|on_select| {
            move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
                if event.keystroke.modifiers.modified() || count == 0 {
                    return;
                }
                let current = selected.unwrap_or(0);
                let next = match event.keystroke.key.as_str() {
                    "up" | "left" => (current + count - 1) % count,
                    "down" | "right" => (current + 1) % count,
                    _ => return,
                };
                cx.stop_propagation();
                on_select(next, window, cx);
            }
        });

        let options = self
            .options
            .into_iter()
            .enumerate()
            .map(|(index, (id, name, show_as))| {
                let on = selected == Some(index);
                let group = SharedString::from(format!("{id}.group"));
                let (fill, hover, border) = match (self.disabled, on) {
                    (true, true) => (
                        colors.accent_fill_color_disabled,
                        colors.accent_fill_color_disabled,
                        colors.subtle_fill_color_transparent,
                    ),
                    (true, false) => (
                        colors.subtle_fill_color_transparent,
                        colors.subtle_fill_color_transparent,
                        colors.control_strong_stroke_color_disabled,
                    ),
                    (false, true) => (
                        colors.accent_fill_color_default,
                        colors.accent_fill_color_secondary,
                        colors.subtle_fill_color_transparent,
                    ),
                    (false, false) => (
                        colors.control_alt_fill_color_secondary,
                        colors.control_alt_fill_color_tertiary,
                        colors.control_strong_stroke_color_default,
                    ),
                };
                let dot = if self.disabled {
                    colors.text_on_accent_fill_color_disabled
                } else {
                    colors.text_on_accent_fill_color_primary
                };
                // WinUI's sizes: the dot grows under the pointer and shrinks when pressed.
                let dot_size = match show_as {
                    ShowAs::Hovered => px(14.),
                    ShowAs::Pressed => px(10.),
                    _ => px(12.),
                };
                let circle = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(metrics::CHECKBOX_SIZE)
                    .rounded_full()
                    .border_1()
                    .border_color(border)
                    .bg(if show_as == ShowAs::Hovered {
                        hover
                    } else {
                        fill
                    })
                    .when(!self.disabled, |circle| {
                        circle.group_hover(group.clone(), |style| style.bg(hover))
                    })
                    .when(on, |circle| {
                        circle.child(div().id("dot").size(dot_size).rounded_full().bg(dot).when(
                            !self.disabled && show_as == ShowAs::Live,
                            |dot| {
                                dot.group_hover(group.clone(), |style| style.size(px(14.)))
                                    .group_active(group.clone(), |style| style.size(px(10.)))
                            },
                        ))
                    });
                let on_select = on_select.clone();
                // The keyboard is on the chosen one, or on the first while nothing is chosen.
                let stop = focus_handle
                    .clone()
                    .filter(|_| selected.unwrap_or(0) == index);
                div()
                    .control(id, Role::RadioButton, name.clone())
                    .aria_toggled(Toggled::from(on))
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(count)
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
                    .when_some(stop, |line, handle| line.track_focus(&handle))
                    .focus_ring(&theme)
                    .when(show_as == ShowAs::Focused, |line| {
                        line.shadow(focus_ring_shadows(&theme))
                    })
                    .child(circle)
                    .child(name)
                    .when_some(on_select, |line, on_select| {
                        line.on_click(move |_, window, cx| on_select(index, window, cx))
                    })
            })
            .collect::<Vec<_>>();
        div()
            .control(self.id, Role::RadioGroup, self.name)
            .flex()
            .flex_col()
            .items_start()
            .gap(metrics::SPACE_M)
            .when_some(on_key, |group, on_key| group.on_key_down(on_key))
            .children(options)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Modifiers, Render, TestAppContext, VisualTestContext};

    use super::*;
    use crate::{Theme, ThemeChoice};

    struct Host {
        choice: Option<usize>,
        focus: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let this = cx.weak_entity();
            RadioGroup::new("tabs", "Tabs", self.choice)
                .option("top", "Along the top")
                .option("side", "Down the side")
                .option("none", "None")
                .track_focus(&self.focus)
                .on_select(move |index, _, cx| {
                    this.update(cx, |this, cx| {
                        this.choice = Some(index);
                        cx.notify();
                    })
                    .ok();
                })
        }
    }

    #[gpui::test]
    fn the_arrows_choose_and_the_keyboard_follows(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(ThemeChoice::Light, cx));
        let window = cx.add_window(|window, cx| {
            let focus = cx.focus_handle().tab_index(0).tab_stop(true);
            window.focus(&focus, cx);
            Host {
                choice: None,
                focus,
            }
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let choice = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.platform_window().simulate_scheduled_frame();
            cx.run_until_parked();
            window
                .read_with(cx, |host, _| host.choice)
                .expect("the window is open")
        };
        for (key, expected) in [
            ("space", 0),
            ("down", 1),
            ("right", 2),
            ("down", 0),
            ("up", 2),
        ] {
            cx.simulate_keystrokes(key);
            assert_eq!(choice(&mut cx), Some(expected), "{key}");
        }
        let side = cx
            .debug_bounds("side")
            .expect("it is on the screen")
            .center();
        cx.simulate_click(side, Modifiers::none());
        assert_eq!(choice(&mut cx), Some(1));
        cx.simulate_keystrokes("up");
        assert_eq!(
            choice(&mut cx),
            Some(0),
            "the click took the keyboard along"
        );
    }
}
