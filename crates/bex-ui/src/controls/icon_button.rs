use std::rc::Rc;

use gpui::{
    App, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, Toggled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconName, IconSource, Label, TooltipExt as _, TooltipPlacement, TypeExt as _,
    focus_ring_shadows, metrics, with_shortcut,
};

use super::{Press, PressHandler, ShowAs, reachable};

/// The button of the navigation row, the command bar and the tab strip: an icon without a frame that gets a
/// background under the pointer.
///
/// It can show its name beside the icon and a chevron when it opens a menu. The tooltip makes itself: name and
/// shortcut on a button that shows only an icon, and on a button with a visible name only when there is a
/// shortcut to tell.
///
/// Clicking it leaves the keyboard focus where it was.
#[derive(IntoElement)]
pub struct IconButton {
    id: SharedString,
    name: SharedString,
    short_name: Option<SharedString>,
    icon: Option<IconSource>,
    show_name: bool,
    chevron: bool,
    width: Pixels,
    height: Pixels,
    icon_size: Option<Pixels>,
    shortcut: Option<SharedString>,
    tooltip: TooltipPlacement,
    toggled: Option<bool>,
    expanded: Option<bool>,
    disabled: bool,
    disabled_reason: Option<SharedString>,
    occlude: bool,
    subdued: bool,
    show_as: ShowAs,
    focus_handle: Option<FocusHandle>,
    on_press: Option<PressHandler>,
}

impl IconButton {
    /// A 32 x 32 button. `id` is its automation id and `name` what it does, in the words of the UX spec.
    pub fn new(
        id: impl Into<SharedString>,
        icon: impl Into<IconSource>,
        name: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            short_name: None,
            icon: Some(icon.into()),
            show_name: false,
            chevron: false,
            width: metrics::ICON_BUTTON_SIZE,
            height: metrics::ICON_BUTTON_SIZE,
            icon_size: None,
            shortcut: None,
            tooltip: TooltipPlacement::Below,
            toggled: None,
            expanded: None,
            disabled: false,
            disabled_reason: None,
            occlude: false,
            subdued: false,
            show_as: ShowAs::Live,
            focus_handle: None,
            on_press: None,
        }
    }

    /// Sets width and height. The width is the smallest one when the name is shown.
    pub fn size(mut self, width: Pixels, height: Pixels) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    /// Overrides the icon's own size.
    pub fn icon_size(mut self, size: Pixels) -> Self {
        self.icon_size = Some(size);
        self
    }

    /// Shows the name beside the icon.
    pub fn show_name(mut self, show: bool) -> Self {
        self.show_name = show;
        self
    }

    /// The word beside the icon, when that is less than the whole name: "Preview" on the button that is called
    /// "Preview pane". The tooltip and accessibility tools keep the whole name.
    pub fn short_name(mut self, name: Option<impl Into<SharedString>>) -> Self {
        self.short_name = name.map(Into::into);
        self
    }

    /// Marks a button that opens a menu: a chevron, and `expanded` for accessibility tools.
    pub fn menu(mut self, open: bool) -> Self {
        self.chevron = true;
        self.expanded = Some(open);
        self
    }

    /// Says whether the thing this button opens is open, without drawing a chevron.
    pub fn expanded(mut self, open: bool) -> Self {
        self.expanded = Some(open);
        self
    }

    /// Makes it a switch that is on or off. On looks like hover.
    pub fn toggled(mut self, on: bool) -> Self {
        self.toggled = Some(on);
        self
    }

    /// Greys the button out. It stays in place and keeps its tooltip, but does nothing. A button that has the keyboard
    /// keeps it until the person moves on.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Says why the button is greyed out, in a sentence: "This folder is read-only." It is the second line of the
    /// tooltip and the description for accessibility tools. Without `disabled(true)` it does nothing.
    pub fn disabled_reason(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        self.disabled_reason = reason.map(Into::into);
        self
    }

    /// The keys that do the same, as they are written on the keyboard: "Alt+Left".
    pub fn shortcut(mut self, shortcut: Option<impl Into<SharedString>>) -> Self {
        self.shortcut = shortcut.map(Into::into);
        self
    }

    /// Where the tooltip goes. Below unless said otherwise.
    pub fn tooltip_placement(mut self, placement: TooltipPlacement) -> Self {
        self.tooltip = placement;
        self
    }

    /// Needed inside the title bar's drag area: without it Windows takes the click and moves the window.
    pub fn occlude(mut self) -> Self {
        self.occlude = true;
        self
    }

    /// Draws the icon in the secondary text colour: chevrons between folders, the small buttons beside the tabs.
    pub fn subdued(mut self) -> Self {
        self.subdued = true;
        self
    }

    /// Lets the keyboard reach the button through `handle`. In a bar, get it from [`crate::Roving`].
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Draws one state for the gallery.
    pub fn show_as(mut self, state: ShowAs) -> Self {
        self.show_as = state;
        self
    }

    /// What the button does.
    pub fn on_press(mut self, handler: impl Fn(&Press, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let probe = BoundsProbe::new();
        let lit = self.toggled == Some(true) || self.expanded == Some(true);
        let reason = self.disabled_reason.filter(|_| self.disabled);
        let tooltip = (!self.show_name || self.shortcut.is_some() || reason.is_some()).then(|| {
            let name = with_shortcut(&self.name, self.shortcut.as_deref());
            match &reason {
                Some(reason) => format!("{name}\n{reason}").into(),
                None => name,
            }
        });
        let focus_handle = reachable(self.focus_handle, self.disabled, window);

        div()
            .control(self.id.clone(), Role::Button, self.name.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(self.height)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .text_color(if self.disabled {
                colors.text_fill_color_disabled
            } else if self.subdued {
                colors.text_fill_color_secondary
            } else {
                colors.text_fill_color_primary
            })
            .map(|button| {
                if self.show_name || self.chevron {
                    button
                        .min_w(self.width)
                        .px(metrics::SPACE_S)
                        .gap(metrics::SPACE_S)
                } else {
                    button.w(self.width)
                }
            })
            .when(lit, |button| button.bg(colors.subtle_fill_color_secondary))
            .when(!self.disabled, |button| {
                button
                    .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                    .active(|style| {
                        style
                            .bg(colors.subtle_fill_color_tertiary)
                            .text_color(colors.text_fill_color_secondary)
                    })
            })
            .when(self.occlude, |button| button.occlude())
            .when(self.disabled, |button| button.aria_disabled(true))
            .when_some(reason, |button, reason| button.aria_description(reason))
            .when_some(self.toggled, |button, on| {
                button.aria_toggled(Toggled::from(on))
            })
            .when_some(self.expanded, |button, open| button.aria_expanded(open))
            .when_some(self.shortcut.clone(), |button, keys| {
                button.aria_keyshortcuts(keys)
            })
            .when_some(focus_handle, |button, handle| button.track_focus(&handle))
            .focus_ring(&theme)
            .map(|button| match self.show_as {
                ShowAs::Live => button,
                ShowAs::Hovered => button.bg(colors.subtle_fill_color_secondary),
                ShowAs::Pressed => button
                    .bg(colors.subtle_fill_color_tertiary)
                    .text_color(colors.text_fill_color_secondary),
                ShowAs::Focused => button.shadow(focus_ring_shadows(&theme)),
            })
            .keep_focus_on_click()
            .when_some(self.icon, |button, icon| {
                let icon = Icon::new(icon);
                button.child(match self.icon_size {
                    Some(size) => icon.size(size),
                    None => icon,
                })
            })
            .when(self.show_name, |button| {
                button.child(
                    div()
                        .type_list(&theme.fonts)
                        .child(Label::new(self.short_name.unwrap_or(self.name))),
                )
            })
            .when(self.chevron, |button| {
                // The chevron belongs to the name, so it sits closer to it than the icon does.
                button.child(
                    div()
                        .ml(px(-2.))
                        .child(Icon::new(IconName::ChevronDown).color(if self.disabled {
                            colors.text_fill_color_disabled
                        } else {
                            colors.text_fill_color_secondary
                        })),
                )
            })
            .probe_bounds(&probe)
            .when_some(tooltip, |button, text| {
                button.tooltip_text(self.id.clone(), text, self.tooltip)
            })
            .when_some(
                self.on_press.filter(|_| !self.disabled),
                |button, on_press| {
                    button.on_click(move |event, window, cx| {
                        let press = Press {
                            event: event.clone(),
                            bounds: probe.bounds(),
                        };
                        on_press(&press, window, cx);
                    })
                },
            )
    }
}
