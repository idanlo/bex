//! A path that can be walked with the pointer and the keyboard, with and without room for all of it.

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};

use crate::{
    ActiveTheme as _, Breadcrumb, BreadcrumbBar, BreadcrumbEvent, BreadcrumbMenu, TypeExt as _,
    metrics,
};

const PATH: [&str; 6] = [
    "This PC",
    "Local Disk (C:)",
    "Users",
    "sam",
    "Documents",
    "Quarterly planning 2026",
];

pub(super) struct LivePath {
    bars: [Entity<BreadcrumbBar>; 2],
    /// What the bars said last.
    said: String,
}

impl LivePath {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let bars = ["wide", "narrow"].map(|name| {
            let bar = cx.new(|cx| {
                let mut bar = BreadcrumbBar::new(format!("gallery.live.path.{name}"));
                bar.set_crumbs(PATH.map(Breadcrumb::new).to_vec(), window, cx);
                bar
            });
            cx.subscribe_in(&bar, window, |this, bar, event, window, cx| {
                this.said = match event {
                    BreadcrumbEvent::Open { index, event } => {
                        let crumbs = PATH[..=*index].iter().copied().map(Breadcrumb::new);
                        bar.update(cx, |bar, cx| bar.set_crumbs(crumbs.collect(), window, cx));
                        format!("Open {index}, Ctrl {}", event.modifiers().control)
                    }
                    BreadcrumbEvent::Menu { index, press } => {
                        // A second press closes it.
                        bar.update(cx, |bar, cx| {
                            bar.set_open_menu(Some(BreadcrumbMenu::Inside(*index)), cx);
                        });
                        format!("Menu {index} under {:?}", press.bounds.bottom_left())
                    }
                    BreadcrumbEvent::Hidden { count, press } => {
                        format!("Hidden {count} under {:?}", press.bounds.bottom_left())
                    }
                    BreadcrumbEvent::Edit => {
                        bar.update(cx, |bar, cx| {
                            bar.set_crumbs(PATH.map(Breadcrumb::new).to_vec(), window, cx);
                        });
                        "Edit".to_owned()
                    }
                    BreadcrumbEvent::ContextMenu { index, .. } => format!("Context menu {index:?}"),
                };
                cx.notify();
            })
            .detach();
            bar
        });
        Self {
            bars,
            said: String::new(),
        }
    }
}

impl Render for LivePath {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let frame = |bar: &Entity<BreadcrumbBar>, width| {
            div()
                .w(px(width))
                .max_w_full()
                .h(metrics::CONTROL_HEIGHT)
                .px(metrics::SPACE_XS)
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .border_1()
                .border_color(colors.control_stroke_color_default)
                .bg(colors.control_fill_color_default)
                .child(bar.clone())
        };
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .child(frame(&self.bars[0], 640.))
            .child(frame(&self.bars[1], 260.))
            .child(
                div()
                    .type_list(&theme.fonts)
                    .text_color(colors.text_fill_color_secondary)
                    .child(self.said.clone()),
            )
    }
}
