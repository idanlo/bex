//! A window with a Windows 11-style title bar that GPUI hit-tests natively.
//!
//! The app draws the caption buttons; Windows performs min/max/close, shows the snap-layout
//! flyout over the maximize button, and handles drag, double-click and the system menu.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::{
    App, Application, Bounds, Context, Hsla, QuitMode, Rgba, SharedString, TitlebarOptions, Window,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowOptions,
    div, prelude::*, px, rgb, rgba, size,
};

const TITLE_BAR_HEIGHT: f32 = 40.;

fn application() -> Application {
    #[cfg(windows)]
    {
        Application::with_platform(std::rc::Rc::new(
            gpui_platform_windows::WindowsPlatform::new(false).expect("start the Windows platform"),
        ))
    }
    #[cfg(not(windows))]
    {
        gpui_platform::application()
    }
}

fn is_dark(window: &Window) -> bool {
    matches!(
        window.appearance(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

struct Shell {
    title: SharedString,
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Mica follows the system theme by itself; our own colors need a redraw.
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        // The caption text dims while the window is inactive.
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        Self {
            title: "Bex".into(),
        }
    }

    fn caption_button(
        &self,
        id: &'static str,
        label: &'static str,
        glyph: &'static str,
        area: WindowControlArea,
        window: &Window,
    ) -> impl IntoElement {
        let close = matches!(area, WindowControlArea::Close);
        let (hover, active): (Rgba, Rgba) = match (close, is_dark(window)) {
            (true, _) => (rgb(0xc42b1c), rgba(0xc42b1ce6)),
            (false, true) => (rgba(0xffffff0f), rgba(0xffffff0a)),
            (false, false) => (rgba(0x0000000a), rgba(0x00000006)),
        };
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            // The hit-test area is all Windows needs. Do not also call minimize_window() here.
            .window_control_area(area)
            // Required: the first area in paint order wins, and the drag area around these
            // buttons paints first. Occluding takes it out of the hit test. Tabs need it too.
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .w(px(46.))
            .h_full()
            .font_family("Segoe Fluent Icons")
            .text_size(px(10.))
            .hover(move |style| {
                let style = style.bg(hover);
                if close {
                    style.text_color(gpui::white())
                } else {
                    style
                }
            })
            .active(move |style| style.bg(active))
            .child(glyph)
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let dark = is_dark(window);
        let text: Hsla = if dark {
            gpui::white()
        } else {
            rgb(0x1a1a1a).into()
        };
        let text = text.opacity(if window.is_window_active() { 1. } else { 0.6 });
        let maximize = if window.is_maximized() {
            "\u{E923}"
        } else {
            "\u{E922}"
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            // Opaque only where Mica is unavailable (Windows 10, or this sample on macOS).
            .when(!cfg!(windows), |el| {
                el.bg(if dark { rgb(0x202020) } else { rgb(0xf3f3f3) })
            })
            .font_family(if cfg!(windows) {
                "Segoe UI Variable Text"
            } else {
                ".SystemUIFont"
            })
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(text)
            .child(
                div()
                    .id("title-bar")
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(TITLE_BAR_HEIGHT))
                    .w_full()
                    // Everything not covered by another area or `.occlude()` drags the window.
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .flex_1()
                            .px_4()
                            .text_size(px(12.))
                            .child(self.title.clone()),
                    )
                    .when(!window.is_fullscreen(), |bar| {
                        bar.child(self.caption_button(
                            "minimize",
                            "Minimize",
                            "\u{E921}",
                            WindowControlArea::Min,
                            window,
                        ))
                        .child(self.caption_button(
                            "maximize",
                            if window.is_maximized() {
                                "Restore"
                            } else {
                                "Maximize"
                            },
                            maximize,
                            WindowControlArea::Max,
                            window,
                        ))
                        .child(self.caption_button(
                            "close",
                            "Close",
                            "\u{E8BB}",
                            WindowControlArea::Close,
                            window,
                        ))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .m_2()
                    .mt_0()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if dark {
                        rgba(0x00000033)
                    } else {
                        rgba(0x0000000f)
                    })
                    .bg(if dark {
                        rgba(0x3a3a3a4d)
                    } else {
                        rgba(0xffffff80)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("Hello from Bex"),
            )
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(480.), px(320.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Bex".into()),
                        // Removes the native caption but keeps the frame, shadow and snapping.
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    window_background: WindowBackgroundAppearance::MicaBackdrop,
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Shell::new(window, cx)),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
