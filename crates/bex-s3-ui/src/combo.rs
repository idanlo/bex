//! A box that shows one choice of a list, and opens the list.
//!
//! `bex-ui` has none yet. This is made of its pieces, so that it can move there as it is.

use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconName, Label, TypeExt as _, metrics,
};
use bex_workbench::{
    OverlayId, OverlayMotion, OverlayOptions, OverlayStack, Placement,
    actions::{Activate, Dismiss, MoveDown, MoveFirst, MoveLast, MoveUp},
    context, show_overlay,
};
use gpui::{
    App, AppContext as _, Bounds, Context, DismissEvent, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, point, prelude::FluentBuilder as _, px, size,
};

/// How far the list reaches past the box on each side, so that the text in it lies over the text in the box.
const OVERHANG: Pixels = px(5.);
/// Above and below the choices.
const LIST_PADDING: Pixels = px(2.);
/// The mark beside the current choice.
const PILL: (Pixels, Pixels) = (px(3.), px(16.));

/// The person chose something else. The index is the choice's place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chosen(pub usize);

pub(crate) struct ComboBox {
    id: SharedString,
    name: SharedString,
    choices: Vec<SharedString>,
    selected: Option<usize>,
    /// Shown while nothing is chosen.
    hint: SharedString,
    error: Option<SharedString>,
    probe: BoundsProbe,
    focus_handle: FocusHandle,
    open: Option<OverlayId>,
    _closed: Subscription,
}

impl EventEmitter<Chosen> for ComboBox {}

impl Focusable for ComboBox {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ComboBox {
    pub fn new(
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        choices: Vec<SharedString>,
        selected: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let stack = OverlayStack::of(window, cx);
        Self {
            id: id.into(),
            name: name.into(),
            choices,
            selected,
            hint: SharedString::default(),
            error: None,
            probe: BoundsProbe::new(),
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            open: None,
            _closed: cx.observe(&stack, |combo: &mut Self, stack, cx| {
                if combo.open.is_some_and(|id| !stack.read(cx).is_open(id)) {
                    combo.open = None;
                    cx.notify();
                }
            }),
        }
    }

    /// Changes what can be chosen. `hint` is shown while nothing is.
    pub fn set_choices(
        &mut self,
        choices: Vec<SharedString>,
        selected: Option<usize>,
        hint: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.choices = choices;
        self.selected = selected;
        self.hint = hint.into();
        cx.notify();
    }

    pub fn selected(&self) -> Option<&SharedString> {
        self.choices.get(self.selected?)
    }

    pub fn set_error(&mut self, error: Option<SharedString>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.choices.len() && self.selected != Some(index) {
            self.selected = Some(index);
            cx.emit(Chosen(index));
            cx.notify();
        }
    }

    /// Up and Down change the choice without opening the list, as in Windows.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = match self.selected {
            Some(index) => index.saturating_add_signed(delta),
            None => 0,
        };
        self.choose(next.min(self.choices.len().saturating_sub(1)), cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.shift || modifiers.platform {
            return;
        }
        match (keystroke.key.as_str(), modifiers.alt) {
            ("down" | "up", true) | ("f4" | "enter" | "space", false) => self.show(window, cx),
            ("up", false) => self.step(-1, cx),
            ("down", false) => self.step(1, cx),
            ("home", false) => self.choose(0, cx),
            ("end", false) => self.choose(self.choices.len().saturating_sub(1), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choices.is_empty() || self.open.is_some() {
            return;
        }
        let row = cx.theme().sizes.menu_item_height + metrics::MENU_ITEM_MARGIN_Y * 2.;
        let bounds = list_bounds(
            self.probe.bounds(),
            row,
            self.choices.len(),
            self.selected.unwrap_or(0),
            window.viewport_size().height,
        );
        let list = cx.new(|cx| ComboList {
            id: self.id.clone(),
            name: self.name.clone(),
            choices: self.choices.clone(),
            selected: self.selected,
            highlighted: self.selected.unwrap_or(0),
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        });
        list.read(cx)
            .scroll
            .scroll_to_item(self.selected.unwrap_or(0));
        cx.subscribe(&list, |combo, _, chosen: &Chosen, cx| {
            combo.choose(chosen.0, cx);
        })
        .detach();
        let options = OverlayOptions::flyout(Placement::Fixed(bounds), OverlayMotion::None);
        self.open = Some(show_overlay(list, options, window, cx));
        cx.notify();
    }
}

/// Where the list goes: over the box, with the current choice exactly on it, as far as the window allows.
fn list_bounds(
    combo: Bounds<Pixels>,
    row: Pixels,
    count: usize,
    selected: usize,
    window_height: Pixels,
) -> Bounds<Pixels> {
    let margin = metrics::OVERLAY_WINDOW_MARGIN;
    let around = (LIST_PADDING + metrics::STROKE_WIDTH) * 2.;
    let height = (row * count as f32 + around).min(window_height - margin * 2.);
    let on_it = combo.center().y - row * (selected as f32 + 0.5) - around / 2.;
    let top = on_it.min(window_height - margin - height).max(margin);
    Bounds {
        origin: point(combo.left() - OVERHANG, top),
        size: size(combo.size.width + OVERHANG * 2., height),
    }
}

impl Render for ComboBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let chosen = self.selected().cloned();
        let empty = self.choices.is_empty();
        let text = chosen.clone().unwrap_or_else(|| self.hint.clone());
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_XS)
            .child(
                div()
                    .control(self.id.clone(), Role::ComboBox, self.name.clone())
                    .aria_value(text.clone())
                    .aria_expanded(self.open.is_some())
                    .when_some(self.error.clone(), |combo, error| {
                        combo.aria_description(error)
                    })
                    .track_focus(&self.focus_handle)
                    .focus_ring(&theme)
                    .flex()
                    .items_center()
                    .h(theme.sizes.control_height)
                    .pl(px(11.))
                    .pr(px(9.))
                    .gap(metrics::SPACE_S)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .border_1()
                    .border_color(if self.error.is_some() {
                        colors.system_fill_color_critical
                    } else {
                        colors.control_stroke_color_default
                    })
                    .bg(colors.control_fill_color_default)
                    .type_body(&theme.fonts)
                    .text_color(if chosen.is_some() {
                        colors.text_fill_color_primary
                    } else {
                        colors.text_fill_color_secondary
                    })
                    .when(!empty, |combo| {
                        combo
                            .hover(|style| style.bg(colors.control_fill_color_secondary))
                            .active(|style| style.bg(colors.control_fill_color_tertiary))
                    })
                    .child(div().flex_1().min_w_0().child(Label::new(text)))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(metrics::CHEVRON_SIZE)
                            .color(colors.text_fill_color_secondary),
                    )
                    .probe_bounds(&self.probe)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .on_click(cx.listener(|combo, event: &gpui::ClickEvent, window, cx| {
                        // Enter and Space arrive as clicks too, and the key has been dealt with.
                        if !event.is_keyboard() {
                            combo.show(window, cx);
                        }
                    })),
            )
            .when_some(self.error.clone(), |combo, error| {
                combo.child(
                    div()
                        .type_list(&theme.fonts)
                        .text_color(colors.system_fill_color_critical)
                        .child(error),
                )
            })
    }
}

/// The open list.
struct ComboList {
    id: SharedString,
    name: SharedString,
    choices: Vec<SharedString>,
    selected: Option<usize>,
    highlighted: usize,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
}

impl EventEmitter<DismissEvent> for ComboList {}
impl EventEmitter<Chosen> for ComboList {}

impl Focusable for ComboList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ComboList {
    fn highlight(&mut self, index: usize, cx: &mut Context<Self>) {
        self.highlighted = index.min(self.choices.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.highlighted);
        cx.notify();
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        cx.emit(Chosen(index));
        cx.emit(DismissEvent);
    }

    /// A letter goes to the next choice that starts with it.
    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform {
            return;
        }
        let Some(typed) = keystroke.key_char.as_deref().map(str::to_lowercase) else {
            return;
        };
        let count = self.choices.len();
        let next = (1..=count)
            .map(|step| (self.highlighted + step) % count)
            .find(|index| self.choices[*index].to_lowercase().starts_with(&typed));
        if let Some(index) = next {
            self.highlight(index, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for ComboList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let row = |(index, choice): (usize, &SharedString)| {
            let current = self.selected == Some(index);
            div()
                .control(
                    format!("{}.item:{index}", self.id),
                    Role::ListBoxOption,
                    choice.clone(),
                )
                .aria_selected(current)
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .h(theme.sizes.menu_item_height)
                .my(metrics::MENU_ITEM_MARGIN_Y)
                .mx(metrics::MENU_ITEM_MARGIN_X)
                .px(metrics::MENU_ITEM_PADDING)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .when(self.highlighted == index, |row| {
                    row.bg(colors.subtle_fill_color_secondary)
                        .aria_active_descendant()
                })
                .active(|style| style.bg(colors.subtle_fill_color_tertiary))
                .when(current, |row| {
                    row.child(
                        div()
                            .absolute()
                            .left_0()
                            .top((theme.sizes.menu_item_height - PILL.1) / 2.)
                            .w(PILL.0)
                            .h(PILL.1)
                            .rounded(metrics::TILE_CORNER_RADIUS)
                            .bg(colors.accent_fill_color_default),
                    )
                })
                .child(Label::new(choice.clone()))
                .on_hover(cx.listener(move |list, hovered: &bool, _, cx| {
                    if *hovered && list.highlighted != index {
                        list.highlighted = index;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |list, _, _, cx| list.choose(index, cx)))
        };
        let last = self.choices.len().saturating_sub(1);
        div()
            .control(
                format!("{}.list", self.id),
                Role::ListBox,
                self.name.clone(),
            )
            .key_context(context::MENU)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .py(LIST_PADDING)
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_quarternary)
            .border_1()
            .border_color(colors.surface_stroke_color_flyout)
            .type_body(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_action(cx.listener(|list, _: &MoveUp, _, cx| {
                list.highlight(list.highlighted.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|list, _: &MoveDown, _, cx| {
                list.highlight(list.highlighted + 1, cx);
            }))
            .on_action(cx.listener(|list, _: &MoveFirst, _, cx| list.highlight(0, cx)))
            .on_action(cx.listener(move |list, _: &MoveLast, _, cx| list.highlight(last, cx)))
            .on_action(cx.listener(|list, _: &Activate, _, cx| {
                list.choose(list.highlighted, cx);
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(DismissEvent)))
            .on_key_down(cx.listener(Self::on_key_down))
            .children(self.choices.iter().enumerate().map(row))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_choice_lies_on_the_box() {
        let combo = Bounds {
            origin: point(px(100.), px(300.)),
            size: size(px(370.), px(32.)),
        };
        let row = px(36.);
        for selected in 0..4 {
            let list = list_bounds(combo, row, 4, selected, px(900.));
            let middle = list.top() + px(3.) + row * (selected as f32 + 0.5);
            assert_eq!(middle, combo.center().y);
            assert_eq!(list.left(), px(95.));
        }
        // At the edges it stays in the window instead.
        let list = list_bounds(combo, row, 40, 39, px(400.));
        assert_eq!((list.top(), list.bottom()), (px(8.), px(392.)));
    }
}
