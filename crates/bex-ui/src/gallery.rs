//! Every control in every state, in both themes. `bex.exe --gallery` opens it.
//!
//! When you add a control, add a `section` here in the same change: it is the first place a reviewer looks, and
//! the place to compare against the mockups. The left half is always light and the right half always dark.

use gpui::{
    App, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Render, Role, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    ActiveTheme as _, Button, ControlExt as _, Divider, Elevation, ElevationExt as _, Icon,
    IconButton, IconName, Label, Meter, Shorten, ShowAs, Splitter, Theme, ThemeMode, ThemeScope,
    TooltipLayer, TypeExt as _, metrics,
};

/// The gallery's view. Put it in a window of its own.
pub struct Gallery {
    focus_handle: FocusHandle,
    /// Live controls that the keyboard can walk through with Tab.
    stops: Vec<FocusHandle>,
    splitter: Pixels,
    toggled: bool,
}

const SPLITTER_START: Pixels = px(160.);

impl Gallery {
    /// The gallery with everything at rest.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        // Follow Windows between light and dark.
        cx.observe_window_appearance(window, |_, _, cx| Theme::appearance_changed(cx))
            .detach();
        Self {
            focus_handle,
            stops: (0..5)
                .map(|_| cx.focus_handle().tab_index(0).tab_stop(true))
                .collect(),
            splitter: SPLITTER_START,
            toggled: true,
        }
    }

    fn half(&self, mode: ThemeMode, live: bool, cx: &mut Context<Self>) -> ThemeScope {
        let sections = vec![
            section("Icon buttons", icon_buttons(mode)),
            section("Command buttons", command_buttons(mode)),
            section("Buttons", buttons(mode)),
            section("Text", text()),
            section("Lines, meters, elevation", surfaces()),
            section("Icons", icons()),
        ];
        let live = live.then(|| self.live(cx));
        ThemeScope::new(mode, Half { sections, live })
    }

    /// Controls that work, to try hover, press, focus, tooltips and dragging with a real pointer.
    fn live(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let stop = |index: usize| self.stops[index].clone();
        div()
            .flex()
            .items_center()
            .gap(metrics::SPACE_S)
            .child(
                IconButton::new("gallery.live.refresh", IconName::Refresh, "Refresh")
                    .shortcut(Some("F5"))
                    .track_focus(&stop(0))
                    .on_press(|_, _, _| {}),
            )
            .child(
                IconButton::new("gallery.live.toggle", IconName::PaneRight, "Preview")
                    .show_name(true)
                    .shortcut(Some("Alt+P"))
                    .toggled(self.toggled)
                    .track_focus(&stop(1))
                    .on_press(cx.listener(|this, _, _, cx| {
                        this.toggled = !this.toggled;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("gallery.live.accent", "Copy here")
                    .accent(true)
                    .track_focus(&stop(2))
                    .on_press(|_, _, _| {}),
            )
            .child(
                Button::new("gallery.live.standard", "Cancel")
                    .track_focus(&stop(3))
                    .on_press(|_, _, _| {}),
            )
            .child(
                div()
                    .relative()
                    .h(px(32.))
                    .w(px(280.))
                    .child(
                        div()
                            .h_full()
                            .w(self.splitter)
                            .bg(cx.theme().colors.subtle_fill_color_secondary),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .h_full()
                            .left(self.splitter - metrics::RESIZE_ZONE / 2.)
                            .child(
                                Splitter::new(
                                    "gallery.live.splitter",
                                    "Resize",
                                    self.splitter,
                                    px(80.),
                                    px(280.),
                                )
                                .track_focus(&stop(4))
                                .on_resize({
                                    let this = cx.weak_entity();
                                    move |width, _, cx| {
                                        this.update(cx, |this, cx| {
                                            this.splitter = width;
                                            cx.notify();
                                        })
                                        .ok();
                                    }
                                })
                                .on_reset({
                                    let this = cx.weak_entity();
                                    move |_, cx| {
                                        this.update(cx, |this, cx| {
                                            this.splitter = SPLITTER_START;
                                            cx.notify();
                                        })
                                        .ok();
                                    }
                                }),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .control("gallery", Role::Group, "Control gallery")
            .track_focus(&self.focus_handle)
            .on_key_down(|event, window, cx| {
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                }
            })
            .size_full()
            .child(
                div()
                    .id("gallery.scroll")
                    .size_full()
                    .overflow_y_scroll()
                    // Its own height, not the window's: a stretched row has nothing to scroll.
                    .child(
                        div()
                            .flex()
                            .min_h_full()
                            .child(self.half(
                                ThemeMode::Light,
                                cx.theme().mode == ThemeMode::Light,
                                cx,
                            ))
                            .child(self.half(
                                ThemeMode::Dark,
                                cx.theme().mode == ThemeMode::Dark,
                                cx,
                            )),
                    ),
            )
            .child(TooltipLayer::of(window, cx))
    }
}

/// One half of the window. A control of its own, so that it reads the theme of its [`ThemeScope`].
#[derive(IntoElement)]
struct Half {
    sections: Vec<Section>,
    live: Option<gpui::AnyElement>,
}

impl gpui::RenderOnce for Half {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex_1()
            .min_w_0()
            .min_h_full()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_XL)
            .p(metrics::SPACE_XL)
            .bg(theme.colors.solid_background_fill_color_base)
            .type_list(&theme.fonts)
            .text_color(theme.colors.text_fill_color_primary)
            .child(div().type_subtitle(&theme.fonts).child(match theme.mode {
                ThemeMode::Light => "Light",
                ThemeMode::Dark => "Dark",
            }))
            .when_some(self.live, |half, live| {
                half.child(section("Live: try the pointer, Tab and the arrows", live))
            })
            .children(self.sections)
    }
}

/// A titled part of the gallery.
#[derive(IntoElement)]
struct Section {
    title: &'static str,
    content: gpui::AnyElement,
}

fn section(title: &'static str, content: impl IntoElement) -> Section {
    Section {
        title,
        content: content.into_any_element(),
    }
}

impl gpui::RenderOnce for Section {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .child(
                div()
                    .type_group_label(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(self.title),
            )
            .child(self.content)
    }
}

/// The states every button has, in the order of the design's tables.
const STATES: [(&str, ShowAs, bool); 5] = [
    ("rest", ShowAs::Live, false),
    ("hover", ShowAs::Hovered, false),
    ("pressed", ShowAs::Pressed, false),
    ("focused", ShowAs::Focused, false),
    ("disabled", ShowAs::Live, true),
];

fn prefix(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "gallery.light",
        ThemeMode::Dark => "gallery.dark",
    }
}

fn row() -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_S)
}

fn icon_buttons(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    row()
        .children(STATES.map(|(state, show_as, disabled)| {
            IconButton::new(format!("{prefix}.icon.{state}"), IconName::Refresh, state)
                .show_as(show_as)
                .disabled(disabled)
        }))
        .child(
            IconButton::new(format!("{prefix}.icon.on"), IconName::PaneRight, "on").toggled(true),
        )
        .child(
            IconButton::new(format!("{prefix}.icon.small"), IconName::Close, "small")
                .size(metrics::SMALL_BUTTON_SIZE, metrics::SMALL_BUTTON_SIZE),
        )
}

fn command_buttons(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    row()
        .children(STATES.map(|(state, show_as, disabled)| {
            IconButton::new(format!("{prefix}.command.{state}"), IconName::Add, state)
                .show_name(true)
                .show_as(show_as)
                .disabled(disabled)
        }))
        .child(
            IconButton::new(format!("{prefix}.command.menu"), IconName::Sort, "Sort")
                .show_name(true)
                .menu(false),
        )
        .child(
            IconButton::new(format!("{prefix}.command.open"), IconName::View, "View")
                .show_name(true)
                .menu(true),
        )
}

fn buttons(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    let line = move |accent: bool| {
        row().children(STATES.map(|(state, show_as, disabled)| {
            Button::new(format!("{prefix}.button.{accent}.{state}"), state)
                .accent(accent)
                .show_as(show_as)
                .disabled(disabled)
        }))
    };
    div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_S)
        .child(line(false))
        .child(line(true))
}

#[derive(IntoElement)]
struct TextRamp;

impl gpui::RenderOnce for TextRamp {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let fonts = &theme.fonts;
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_XS)
            .child(
                div()
                    .type_subtitle(fonts)
                    .child("Subtitle 20 / 28: Storage (C:)"),
            )
            .child(
                div()
                    .type_body_strong(fonts)
                    .child("Body strong 14 / 20: report.pdf"),
            )
            .child(
                div()
                    .type_body(fonts)
                    .child("Body 14 / 20: Open file location"),
            )
            .child(
                div()
                    .type_group_label(fonts)
                    .child("Group label 12 / 16: Last week"),
            )
            .child(
                div()
                    .type_list(fonts)
                    .child("List 12 / 16: Quarterly report.docx"),
            )
            .child(
                div()
                    .type_list(fonts)
                    .tabular_digits()
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child("Tabular digits: 1,111 items, 71.4 GB free of 476 GB"),
            )
            .child(
                div()
                    .type_terminal(fonts)
                    .child("Terminal 13 / 18: PS C:\\>"),
            )
            .child(
                div()
                    .type_list(fonts)
                    .w(px(180.))
                    .child(Label::new("A long label gives up its last letters first")),
            )
            .child(
                div().type_list(fonts).w(px(180.)).child(
                    Label::new("Quarterly planning offsite, final version 2.xlsx")
                        .shorten(Shorten::Middle),
                ),
            )
    }
}

fn text() -> impl IntoElement {
    TextRamp
}

#[derive(IntoElement)]
struct Surfaces;

impl gpui::RenderOnce for Surfaces {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let card = |name: &'static str, elevation: Elevation, radius: Pixels| {
            div()
                .w(px(96.))
                .h(px(56.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius)
                .bg(colors.solid_background_fill_color_quarternary)
                .border_1()
                .border_color(colors.surface_stroke_color_flyout)
                .elevation(elevation, &theme)
                .child(name)
        };

        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_L)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(24.))
                    .gap(metrics::SPACE_M)
                    .child("Left")
                    .child(Divider::vertical().length(px(20.)))
                    .child("Right"),
            )
            .child(Divider::horizontal())
            .child(
                div()
                    .w(px(220.))
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_S)
                    .child(Meter::new(0.42))
                    .child(Meter::new(0.93).critical(true))
                    .child(Meter::new(0.6).height(metrics::METER_HEIGHT_LARGE)),
            )
            .child(
                div()
                    .flex()
                    .gap(metrics::SPACE_XL)
                    .child(card(
                        "Tooltip",
                        Elevation::Tooltip,
                        metrics::CONTROL_CORNER_RADIUS,
                    ))
                    .child(card(
                        "Flyout",
                        Elevation::Flyout,
                        metrics::OVERLAY_CORNER_RADIUS,
                    ))
                    .child(card(
                        "Dialog",
                        Elevation::Dialog,
                        metrics::OVERLAY_CORNER_RADIUS,
                    )),
            )
    }
}

fn surfaces() -> impl IntoElement {
    Surfaces
}

fn icons() -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .gap(metrics::SPACE_M)
        .children(IconName::ALL.iter().map(|icon| Icon::new(*icon)))
}
