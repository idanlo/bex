#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui::{
    AccessibleAction, App, AppContext as _, BoxShadow, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, black,
    div, prelude::FluentBuilder as _, px, white,
};

use crate::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconName, IconSource, Label, ThemeMode, TypeExt as _, focus_ring_shadows, metrics,
};

use super::{
    Menu, MenuEntry, MenuItem, MenuItemKind, ShowAs,
    menu::{opens_choices, starts_with},
    reachable,
};

/// Space between the text of the box and its left edge, and between the chevron and the right one, the border included.
const PADDING_LEFT: Pixels = px(12.);
const PADDING_RIGHT: Pixels = px(14.);

type ChangeHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// One of the things a [`Dropdown`] can be set to. A string is one, too.
#[derive(Clone)]
pub struct Choice {
    name: SharedString,
    icon: Option<IconSource>,
    disabled: bool,
}

impl Choice {
    /// A choice with this name.
    pub fn new(name: impl Into<SharedString>) -> Self {
        Self {
            name: name.into(),
            icon: None,
            disabled: false,
        }
    }

    /// Sets the icon before the name.
    pub fn icon(mut self, icon: impl Into<IconSource>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Greys it out. It can't be chosen, and the arrow keys pass it by.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl<T: Into<SharedString>> From<T> for Choice {
    fn from(name: T) -> Self {
        Self::new(name)
    }
}

/// A box that shows one of several choices and opens a menu of all of them. WinUI calls it a combo box.
///
/// For settings and dialogs, where the person sees what is set. It is for up to a dozen choices; two are better served by
/// a [`crate::Switch`] or by radio buttons.
///
/// ```
/// use bex_ui::Dropdown;
/// use gpui::{Context, FocusHandle, IntoElement, ParentElement as _, Render, Window, div};
///
/// struct Appearance {
///     theme: usize,
///     focus_handle: FocusHandle,
/// }
///
/// impl Render for Appearance {
///     fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
///         let this = cx.weak_entity();
///         div().child(
///             Dropdown::new("settings.theme", "Theme", ["Use system setting", "Light", "Dark"])
///                 .current(Some(self.theme))
///                 .track_focus(&self.focus_handle)
///                 .on_change(move |choice, _, cx| {
///                     this.update(cx, |this, cx| {
///                         this.theme = choice;
///                         cx.notify();
///                     })
///                     .ok();
///                 }),
///         )
///     }
/// }
/// ```
///
/// A click, Enter, Space, F4, Alt+Down and Alt+Up open the menu, with the current choice lying over the box. F4 and Alt
/// with an arrow close it again and leave the choice as it was, like Esc. Closed, Up, Down, Home, End and the first letter
/// of a name change the choice at once, as in Windows. It takes the keyboard when it is clicked.
///
/// The box is as wide as its longest choice, and the menu at least as wide as the box. The owner keeps the choice: draw
/// the dropdown again with the new one.
#[derive(IntoElement)]
pub struct Dropdown {
    id: SharedString,
    name: SharedString,
    choices: Vec<Choice>,
    current: Option<usize>,
    placeholder: SharedString,
    width: Option<Pixels>,
    disabled: bool,
    show_as: ShowAs,
    focus_handle: Option<FocusHandle>,
    on_change: Option<ChangeHandler>,
}

impl Dropdown {
    /// A dropdown with nothing chosen. `id` is its automation id and `name` what it sets: the words of its label.
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        choices: impl IntoIterator<Item = impl Into<Choice>>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            choices: choices.into_iter().map(Into::into).collect(),
            current: None,
            placeholder: SharedString::default(),
            width: None,
            disabled: false,
            show_as: ShowAs::Live,
            focus_handle: None,
            on_change: None,
        }
    }

    /// The choice it shows, counted from 0.
    pub fn current(mut self, current: Option<usize>) -> Self {
        self.current = current.filter(|current| *current < self.choices.len());
        self
    }

    /// What it says while nothing is chosen, in grey.
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Sets the width. Dropdowns below each other look better when they all have the same.
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// Greys it out. One that has the keyboard keeps it until the person moves on.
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

    /// Called with the new choice, counted from 0. Choosing the current one again does not call it.
    pub fn on_change(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

/// What outlives a frame: whether the menu is open.
#[derive(Default)]
struct Opened {
    closes: Option<Subscription>,
}

/// What the keys and the pointer need to know of a dropdown.
#[derive(Clone)]
struct Picker {
    name: SharedString,
    choices: Rc<[Choice]>,
    current: Option<usize>,
    on_change: Option<ChangeHandler>,
    opened: Entity<Opened>,
    probe: BoundsProbe,
}

impl Picker {
    fn change(&self, to: usize, window: &mut Window, cx: &mut App) {
        if Some(to) != self.current
            && let Some(on_change) = &self.on_change
        {
            on_change(to, window, cx);
        }
    }

    /// Opens the menu of choices over the box.
    fn open(&self, by_keyboard: bool, window: &mut Window, cx: &mut App) {
        if self.choices.is_empty() {
            return;
        }
        let entries: Vec<MenuEntry> = self
            .choices
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                let picker = self.clone();
                let mut item = MenuItem::new(format!("choice:{index}"), choice.name.clone())
                    .kind(MenuItemKind::Radio(self.current == Some(index)))
                    .disabled(choice.disabled)
                    .on_choose(move |window, cx| picker.change(index, window, cx));
                if let Some(icon) = &choice.icon {
                    item = item.icon(icon.clone());
                }
                item.into()
            })
            .collect();
        // The probe is inside the border.
        let field = self.probe.bounds().dilate(metrics::STROKE_WIDTH);
        let menu = cx.new(|cx| {
            Menu::new(self.name.clone(), entries, cx)
                .choices(self.current, field.size.width)
                .by_keyboard(by_keyboard)
        });
        let place = menu.update(cx, |menu, cx| menu.over(field, window, cx));
        self.opened.update(cx, |opened, cx| {
            opened.closes = Some(cx.observe_release(&menu, |opened: &mut Opened, _, cx| {
                opened.closes = None;
                cx.notify();
            }));
            cx.notify();
        });
        Menu::present(menu, place, window, cx);
    }

    /// The nearest choice that can be chosen from `start` on, going `by` steps at a time. It does not go around.
    fn find(&self, start: Option<usize>, by: isize) -> Option<usize> {
        let mut at = start?;
        while self.choices.get(at)?.disabled {
            at = at.checked_add_signed(by)?;
        }
        Some(at)
    }

    /// Whether the key was for the dropdown.
    fn on_key(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if opens_choices(keystroke) {
            self.open(true, window, cx);
            return true;
        }
        if modifiers.control || modifiers.platform || modifiers.alt {
            return false;
        }
        let key = keystroke.key.as_str();
        let last = self.choices.len().checked_sub(1);
        let to = match key {
            "down" => self.find(Some(self.current.map_or(0, |current| current + 1)), 1),
            "up" => match self.current {
                Some(current) => self.find(current.checked_sub(1), -1),
                None => self.find(last, -1),
            },
            "home" => self.find(Some(0), 1),
            "end" => self.find(last, -1),
            _ => {
                let letter = keystroke
                    .key_char
                    .as_deref()
                    .and_then(|text| text.chars().next())
                    .filter(|letter| letter.is_alphanumeric());
                let Some(letter) = letter else {
                    return false;
                };
                let letter: String = letter.to_lowercase().collect();
                let after = self.current.map_or(0, |current| current + 1);
                (after..self.choices.len()).chain(0..after).find(|index| {
                    let choice = &self.choices[*index];
                    !choice.disabled && starts_with(&choice.name, &letter)
                })
            }
        };
        if let Some(to) = to {
            self.change(to, window, cx);
        }
        true
    }
}

impl RenderOnce for Dropdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let focus_handle = reachable(self.focus_handle, self.disabled, window);
        let opened = window.use_keyed_state(
            SharedString::from(format!("{}.opened", self.id)),
            cx,
            |_, _: &mut Context<Opened>| Opened::default(),
        );
        let is_open = opened.read(cx).closes.is_some();
        let probe = BoundsProbe::new();
        let picker = Picker {
            name: self.name.clone(),
            choices: self.choices.into(),
            current: self.current,
            on_change: self.on_change,
            opened,
            probe: probe.clone(),
        };
        let current = self.current.map(|current| picker.choices[current].clone());
        let shown = current
            .as_ref()
            .map_or(self.placeholder, |choice| choice.name.clone());
        let is_placeholder = current.is_none();

        // The same edge as on a button: light from above.
        let edge = match theme.mode {
            ThemeMode::Light => (px(-1.), black().opacity(0.108)),
            ThemeMode::Dark => (px(1.), white().opacity(0.025)),
        };
        let edge = vec![BoxShadow::new(px(0.), edge.0, edge.1).inset()];
        let hover = colors.control_fill_color_secondary;
        let pressed = colors.control_fill_color_tertiary;

        // The names of all choices, on top of each other and without height, give the box its width.
        let has_icons = picker.choices.iter().any(|choice| choice.icon.is_some());
        let ruler = self.width.is_none().then(|| {
            div()
                .flex()
                .flex_col()
                .h_0()
                .overflow_hidden()
                .children(picker.choices.iter().map(|choice| {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .when(has_icons, |name| {
                            name.pl(metrics::ICON_SIZE + metrics::SPACE_S)
                        })
                        .child(choice.name.clone())
                }))
        });

        div()
            .control(self.id, Role::ComboBox, self.name)
            .aria_value(shown.clone())
            .aria_expanded(is_open)
            .flex()
            .flex_none()
            .items_center()
            .h(theme.sizes.control_height)
            .map(|field| match self.width {
                Some(width) => field.w(width),
                None => field.max_w_full(),
            })
            .pl(PADDING_LEFT - metrics::STROKE_WIDTH)
            .pr(PADDING_RIGHT - metrics::STROKE_WIDTH)
            .gap(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .type_body(&theme.fonts)
            .map(|field| {
                if self.disabled {
                    field
                        .bg(colors.control_fill_color_disabled)
                        .text_color(colors.text_fill_color_disabled)
                        .aria_disabled(true)
                } else {
                    field
                        .bg(colors.control_fill_color_default)
                        .text_color(if is_placeholder {
                            colors.text_fill_color_secondary
                        } else {
                            colors.text_fill_color_primary
                        })
                        .shadow(edge)
                        .hover(|style| style.bg(hover))
                        .active(|style| {
                            style
                                .bg(pressed)
                                .text_color(colors.text_fill_color_secondary)
                        })
                }
            })
            .when_some(focus_handle, |field, handle| {
                let picker = picker.clone();
                field.track_focus(&handle).when(!self.disabled, |field| {
                    field.on_key_down(move |event, window, cx| {
                        if picker.on_key(event, window, cx) {
                            cx.stop_propagation();
                        }
                    })
                })
            })
            .focus_ring(&theme)
            .map(|field| match self.show_as {
                ShowAs::Live => field,
                ShowAs::Hovered => field.bg(hover),
                ShowAs::Pressed => field
                    .bg(pressed)
                    .text_color(colors.text_fill_color_secondary),
                ShowAs::Focused => field.shadow(focus_ring_shadows(&theme)),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics::SPACE_S)
                            .children(
                                current
                                    .and_then(|choice| choice.icon)
                                    .map(|icon| Icon::new(icon).size(metrics::ICON_SIZE)),
                            )
                            .child(Label::new(shown)),
                    )
                    .children(ruler),
            )
            .child(Icon::new(IconName::ChevronDown).color(if self.disabled {
                colors.text_fill_color_disabled
            } else {
                colors.text_fill_color_secondary
            }))
            .probe_bounds(&probe)
            .when(!self.disabled, |field| {
                let by_tool = picker.clone();
                field
                    .on_click(move |event, window, cx| {
                        let by_keyboard = matches!(event, gpui::ClickEvent::Keyboard(_));
                        picker.open(by_keyboard, window, cx);
                    })
                    .on_a11y_action(AccessibleAction::Expand, move |_, window, cx| {
                        by_tool.open(true, window, cx);
                    })
            })
    }
}
