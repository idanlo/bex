//! Every control in every state, in both themes. `bex.exe --gallery` opens it.
//!
//! When you add a control, add a `section` here in the same change: it is the first place a reviewer looks, and
//! the place to compare against the mockups. The left half is always light and the right half always dark.

use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, Role, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    ActiveTheme as _, Button, Checkbox, ControlExt as _, Divider, Elevation, ElevationExt as _,
    FieldLook, Icon, IconButton, IconName, Label, Menu, Meter, ProgressBar, ProgressRing,
    RadioGroup, Scrollbar, Shorten, ShowAs, Splitter, Switch, TextField, Theme, ThemeMode,
    ThemeScope, TooltipLayer, TypeExt as _, metrics,
};

mod live_fields;
mod live_list;
mod live_path;
mod menus;
mod messages;
mod moving;

/// The gallery's view. Put it in a window of its own.
pub struct Gallery {
    focus_handle: FocusHandle,
    /// Live controls that the keyboard can walk through with Tab.
    stops: Vec<FocusHandle>,
    splitter: Pixels,
    toggled: bool,
    fraction: f32,
    live_fields: Vec<Entity<TextField>>,
    live_list: Entity<live_list::LiveList>,
    live_path: Entity<live_path::LivePath>,
    choice: usize,
    /// Shows the bar and the ring that move.
    busy: bool,
    /// Fields keep a state, so each half needs its own.
    fields: [Vec<Entity<TextField>>; 2],
    scroll: [ScrollHandle; 2],
    menus: [Vec<Entity<Menu>>; 2],
    /// The choice of the live dropdown.
    drop_choice: usize,
    overlays: Option<AnyView>,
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
        live_fields::bind_keys(cx);
        let live_fields = live_fields::fields(window, cx);
        let fields = [ThemeMode::Light, ThemeMode::Dark].map(|mode| fields(mode, window, cx));
        let menus = [(); 2].map(|()| menus::panels(cx));
        Self {
            focus_handle,
            fraction: 0.4,
            live_fields,
            live_list: cx.new(|cx| live_list::LiveList::new(window, cx)),
            live_path: cx.new(|cx| live_path::LivePath::new(window, cx)),
            choice: 0,
            busy: false,
            fields,
            scroll: Default::default(),
            menus,
            drop_choice: 0,
            overlays: None,
            stops: (0..15)
                .map(|_| cx.focus_handle().tab_index(0).tab_stop(true))
                .collect(),
            splitter: SPLITTER_START,
            toggled: true,
        }
    }

    /// Draws this above everything else: the overlay stack of the window, which shows the menus of the live part. This
    /// crate has none of its own.
    pub fn overlays(mut self, overlays: impl Into<AnyView>) -> Self {
        self.overlays = Some(overlays.into());
        self
    }

    fn half(&self, mode: ThemeMode, live: bool, cx: &mut Context<Self>) -> ThemeScope {
        let index = usize::from(mode == ThemeMode::Dark);
        let sections = vec![
            section("Icon buttons", icon_buttons(mode)),
            section("Command buttons", command_buttons(mode)),
            section("Buttons", buttons(mode)),
            section(
                "Text fields: rest, focus, empty, disabled, wrong; search; rename; password",
                row().children(
                    self.fields[index]
                        .iter()
                        .map(|field| div().w(px(220.)).child(field.clone())),
                ),
            ),
            section("Check boxes and switches", toggles(mode)),
            section("Radio buttons", messages::radios(mode)),
            section("Dropdowns", menus::dropdowns(mode)),
            section("Menus", menus::show_panels(&self.menus[index])),
            section("Progress and badges", messages::progress(mode)),
            section("Motion: what moves, and what waits", moving::table()),
            section("Messages", messages::bars(mode)),
            section("Dialogs", messages::dialogs(mode)),
            section("Scroll bar", scrolling(mode, &self.scroll[index])),
            section("Text", text()),
            section("Lines, meters, elevation", surfaces()),
            section("Icons", icons()),
        ];
        let live = if live {
            vec![
                section("Live: try the pointer, Tab and the arrows", self.live(cx)),
                section("Live: text", live_fields::show(&self.live_fields)),
                section("Live: a path", self.live_path.clone()),
                section("Live: 500,000 rows", self.live_list.clone()),
            ]
        } else {
            Vec::new()
        };
        ThemeScope::new(mode, Half { sections, live })
    }

    /// Controls that work, to try hover, press, focus, tooltips and dragging with a real pointer.
    fn live(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let stop = |index: usize| self.stops[index].clone();
        let toggle = |this: &gpui::WeakEntity<Self>| {
            let this = this.clone();
            move |on: bool, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    this.toggled = on;
                    cx.notify();
                })
                .ok();
            }
        };
        let this = cx.weak_entity();
        let menus = menus::live(
            self.drop_choice,
            std::array::from_fn(|index| stop(10 + index)),
            this.clone(),
            cx,
        );
        let controls = div()
            .flex()
            .flex_wrap()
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
                Checkbox::new("gallery.live.checkbox", "Preview", self.toggled)
                    .track_focus(&stop(5))
                    .on_change(toggle(&this)),
            )
            .child(
                Switch::new("gallery.live.switch", "Preview", self.toggled)
                    .track_focus(&stop(6))
                    .on_change(toggle(&this)),
            )
            .child(
                RadioGroup::new("gallery.live.tabs", "Tabs", Some(self.choice))
                    .option("gallery.live.tabs.top", "Along the top")
                    .option("gallery.live.tabs.side", "Down the side")
                    .track_focus(&stop(8))
                    .on_select({
                        let this = this.clone();
                        move |choice, _, cx| {
                            this.update(cx, |this, cx| {
                                this.choice = choice;
                                cx.notify();
                            })
                            .ok();
                        }
                    }),
            )
            .child(
                Button::new("gallery.live.busy", if self.busy { "Stop" } else { "Wait" })
                    .track_focus(&stop(9))
                    .on_press(cx.listener(|this, _, _, cx| {
                        this.busy = !this.busy;
                        cx.notify();
                    })),
            )
            .when(self.busy, |live| {
                live.child(ProgressRing::waiting("gallery.live.ring", "Example"))
                    .child(
                        ProgressRing::waiting("gallery.live.ring.small", "Example").size(px(16.)),
                    )
                    .child(
                        div()
                            .w(px(160.))
                            .child(ProgressBar::waiting("gallery.live.waiting", "Example")),
                    )
            })
            .child(
                Button::new("gallery.live.more", "More")
                    .track_focus(&stop(7))
                    .on_press(cx.listener(|this, _, _, cx| {
                        this.fraction = if this.fraction > 0.95 {
                            0.
                        } else {
                            this.fraction + 0.2
                        };
                        cx.notify();
                    })),
            )
            .child(div().w(px(160.)).child(ProgressBar::new(
                "gallery.live.progress",
                "Example",
                self.fraction,
            )))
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
            );
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_M)
            .child(controls)
            .child(menus)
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
            .children(self.overlays.clone())
            .child(TooltipLayer::of(window, cx))
    }
}

/// One half of the window. A control of its own, so that it reads the theme of its [`ThemeScope`].
#[derive(IntoElement)]
struct Half {
    sections: Vec<Section>,
    live: Vec<Section>,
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
            .children(self.live)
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

/// The fields of one half, in the order of the section's title.
fn fields(
    mode: ThemeMode,
    window: &mut Window,
    cx: &mut Context<Gallery>,
) -> Vec<Entity<TextField>> {
    type Build = fn(TextField) -> TextField;
    let cases: [(&str, Build); 9] = [
        ("rest", |field| field.with_text("Quarterly report")),
        ("focused", |field| {
            field.with_text("Quarterly report").show_as(ShowAs::Focused)
        }),
        ("empty", |field| field.placeholder("Name")),
        ("disabled", |field| field.with_text("Quarterly report")),
        ("wrong", |field| field.with_text("a/b")),
        ("search", |field| {
            field
                .look(FieldLook::Bar)
                .search("Clear search")
                .placeholder("Search Downloads")
        }),
        ("searching", |field| {
            field
                .look(FieldLook::Bar)
                .search("Clear search")
                .with_text("report")
        }),
        ("rename", |field| {
            field
                .look(FieldLook::Rename)
                .with_text("Quarterly report.docx")
                .show_as(ShowAs::Focused)
        }),
        ("password", |field| field.password().with_text("secret")),
    ];
    let prefix = prefix(mode);
    cases
        .into_iter()
        .map(|(state, build)| {
            let field = cx.new(|cx| {
                build(TextField::new(
                    format!("{prefix}.field.{state}"),
                    state,
                    window,
                    cx,
                ))
            });
            field.update(cx, |field, cx| match state {
                "disabled" => field.set_disabled(true, cx),
                "wrong" => field.set_error(Some("A name can't contain /".into()), cx),
                "focused" => field.select(0..9, cx),
                "rename" => field.select(0..16, cx),
                _ => {}
            });
            field
        })
        .collect()
}

fn toggles(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    let boxes = |on: bool| {
        row()
            .gap(metrics::SPACE_L)
            .children(STATES.map(|(state, show_as, disabled)| {
                Checkbox::new(format!("{prefix}.checkbox.{on}.{state}"), state, on)
                    .show_as(show_as)
                    .disabled(disabled)
            }))
    };
    let switches = |on: bool| {
        row()
            .gap(metrics::SPACE_L)
            .children(STATES.map(|(state, show_as, disabled)| {
                Switch::new(format!("{prefix}.switch.{on}.{state}"), state, on)
                    .show_as(show_as)
                    .disabled(disabled)
            }))
    };
    div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_M)
        .child(boxes(false))
        .child(boxes(true))
        .child(Checkbox::new(format!("{prefix}.checkbox.mixed"), "mixed", false).mixed(true))
        .child(row().child(switches(false)).child(switches(true)))
}

fn scrolling(mode: ThemeMode, handle: &ScrollHandle) -> impl IntoElement {
    let prefix = prefix(mode);
    div()
        .relative()
        .w(px(220.))
        .h(px(120.))
        .child(
            div()
                .id(format!("{prefix}.scroll"))
                .size_full()
                .overflow_y_scroll()
                .track_scroll(handle)
                .children((1..=40).map(|line| format!("Line {line}"))),
        )
        .child(Scrollbar::vertical(format!("{prefix}.scrollbar"), handle))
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
