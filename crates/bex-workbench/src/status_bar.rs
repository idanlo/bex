//! The line at the bottom: what the current tab says about itself, and what other crates add.

use bex_ui::{ActiveTheme as _, ControlExt as _, Label, TypeExt as _, metrics};
use gpui::{
    AnyView, App, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, Role, Styled as _, Subscription, WeakEntity, Window, div,
};

use crate::{
    TabEvent, context,
    registry::{Registry, StatusSide},
    workbench::{Workbench, WorkbenchEvent},
};

/// The view.
pub(crate) struct StatusBar {
    workbench: WeakEntity<Workbench>,
    items: Vec<(StatusSide, AnyView)>,
    _tab: Subscription,
}

impl StatusBar {
    pub(crate) fn new(workbench: &Entity<Workbench>, cx: &mut Context<Self>) -> Self {
        Self {
            workbench: workbench.downgrade(),
            items: Vec::new(),
            _tab: cx.subscribe(workbench, |_, _, event, cx| match event {
                WorkbenchEvent::ActiveTabChanged
                | WorkbenchEvent::ActiveTabUpdated(TabEvent::Status) => cx.notify(),
                _ => {}
            }),
        }
    }

    /// Makes what other crates have registered. They get the workbench to look at, so neither it nor the bar is borrowed.
    pub(crate) fn add_items(
        this: &Entity<Self>,
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let items = Registry::get(cx).status_items.clone();
        let items: Vec<_> = items
            .into_iter()
            .map(|item| (item.side, (item.create)(workbench, window, cx)))
            .collect();
        this.update(cx, |bar, cx| {
            bar.items = items;
            cx.notify();
        });
    }

    fn side(&self, side: StatusSide) -> Vec<AnyView> {
        self.items
            .iter()
            .filter(|(at, _)| *at == side)
            .map(|(_, view)| view.clone())
            .collect()
    }
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let texts = self
            .workbench
            .upgrade()
            .and_then(|workbench| Some(workbench.read(cx).active_tab()?.status(cx)))
            .unwrap_or_default();
        div()
            .control("status", Role::Status, "Status bar")
            .key_context(context::TOOLBAR)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .size_full()
            .flex()
            .items_center()
            .px(metrics::SPACE_M)
            .gap(metrics::SPACE_L)
            .type_list(&theme.fonts)
            .tabular_digits()
            .text_color(theme.colors.text_fill_color_secondary)
            .children(texts.into_iter().map(|status| {
                div()
                    .control(
                        format!("status.{}", status.id),
                        Role::Label,
                        status.text.clone(),
                    )
                    .min_w_0()
                    .child(Label::new(status.text))
            }))
            .children(self.side(StatusSide::Left))
            .child(div().flex_1())
            .children(self.side(StatusSide::Right))
    }
}
