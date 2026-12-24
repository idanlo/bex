//! A choice of one out of a few, in a page: "Use system setting", "Light", "Dark".

use std::rc::Rc;

use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconName, Label, ThemeMode, TypeExt as _, metrics,
};
use gpui::{
    App, BoxShadow, ClickEvent, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, black, div, px, white,
};

use crate::{MenuItem, MenuItemKind, overlay::show_choices};

type ChooseHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A box with the current choice in it. A click, Enter or Space lists the others over it; Up and Down change it in place.
///
/// The owner keeps the value and passes it in again, as with `bex_ui::Switch`. It is here and not in `bex-ui` because its
/// list is a menu.
#[derive(IntoElement)]
pub struct ComboBox {
    id: SharedString,
    name: SharedString,
    choices: Vec<SharedString>,
    current: usize,
    width: Pixels,
    focus_handle: Option<FocusHandle>,
    on_choose: Option<ChooseHandler>,
}

impl ComboBox {
    /// Wide enough for "Same as current tab", so that all boxes of a page line up on both sides.
    pub const WIDTH: Pixels = px(176.);

    /// A box that shows `choices[current]`. `name` is the setting it belongs to; it is not drawn.
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        choices: Vec<SharedString>,
        current: usize,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            choices,
            current,
            width: Self::WIDTH,
            focus_handle: None,
            on_choose: None,
        }
    }

    /// Lets the keyboard reach it through `handle`.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Called with the place of the new choice in the list. Not called for the one that is current already.
    pub fn on_choose(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_choose = Some(Rc::new(move |index, window, cx| handler(index, window, cx)));
        self
    }
}

impl RenderOnce for ComboBox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let probe = BoundsProbe::new();
        let text = self.choices.get(self.current).cloned().unwrap_or_default();
        // The stronger lower edge of a WinUI control, as `bex_ui::Button` draws it.
        let edge = match theme.mode {
            ThemeMode::Light => (px(-1.), black().opacity(0.108)),
            ThemeMode::Dark => (px(1.), white().opacity(0.025)),
        };
        let edge = vec![BoxShadow::new(px(0.), edge.0, edge.1).inset()];

        let count = self.choices.len();
        let current = self.current;
        let choose: ChooseHandler = match self.on_choose {
            Some(choose) => Rc::new(move |index, window, cx| {
                if index != current {
                    choose(index, window, cx);
                }
            }),
            None => Rc::new(|_, _, _| {}),
        };
        let step = choose.clone();
        let open = {
            let (name, choices) = (self.name.clone(), self.choices.clone());
            let field = probe.clone();
            move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                let items = choices.iter().enumerate().map(|(index, text)| {
                    let choose = choose.clone();
                    MenuItem::new(format!("choice:{index}"), text.clone())
                        .kind(MenuItemKind::Radio(index == current))
                        .on_choose(move |window, cx| choose(index, window, cx))
                });
                show_choices(
                    name.clone(),
                    items.collect(),
                    current,
                    field.bounds(),
                    matches!(event, ClickEvent::Keyboard(_)),
                    window,
                    cx,
                );
            }
        };

        let mut field = div()
            .control(self.id, Role::ComboBox, self.name)
            .aria_value(text.clone())
            .aria_expanded(false)
            .flex()
            .flex_none()
            .items_center()
            .w(self.width)
            .h(theme.sizes.control_height)
            .pl(px(11.))
            .pr(px(9.))
            .gap(metrics::SPACE_S)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .border_1()
            .border_color(colors.control_stroke_color_default)
            .bg(colors.control_fill_color_default)
            .text_color(colors.text_fill_color_primary)
            .shadow(edge)
            .type_body(&theme.fonts)
            .hover(|style| style.bg(colors.control_fill_color_secondary))
            .active(|style| {
                style
                    .bg(colors.control_fill_color_tertiary)
                    .text_color(colors.text_fill_color_secondary)
            })
            .focus_ring(&theme);
        if let Some(handle) = self.focus_handle {
            field = field.track_focus(&handle);
        }
        field
            .child(div().flex_1().min_w_0().child(Label::new(text)))
            .child(
                div()
                    .flex_none()
                    .text_color(colors.text_fill_color_secondary)
                    .child(Icon::new(IconName::ChevronDown).size(metrics::CHEVRON_SIZE)),
            )
            .probe_bounds(&probe)
            .on_click(open)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let index = match event.keystroke.key.as_str() {
                    "up" => current.checked_sub(1),
                    "down" => Some(current + 1),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(index) = index.filter(|index| *index < count) {
                    step(index, window, cx);
                }
            })
    }
}
