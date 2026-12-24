//! The `bex` binary: wiring, manifest, icon, command line.
//!
//! It starts the platform, gives every crate its `init`, and opens the first window. It holds no features.
//!
//! | Argument | |
//! | --- | --- |
//! | `--gallery` | Opens the control gallery of `bex-ui` instead of a window |
//!
//! | Variable | |
//! | --- | --- |
//! | `BEX_DATA_DIR` | Where settings and logs go. `%LOCALAPPDATA%\Bex` when it is not set |
//! | `BEX_LOG` | `error`, `warn`, `info`, `debug` or `trace`. `info` when it is not set |
//! | `BEX_THEME` | `light` or `dark` instead of what Windows says |
//! | `BEX_LAYOUT` | For tests until there are settings, with commas between: `side` or `collapsed` puts the tabs down the side, `preview` shows the preview pane |
#![windows_subsystem = "windows"]

mod logging;
mod placeholder;
#[cfg(windows)]
mod system_look;

use std::time::Instant;

use bex_core::Backends;
use bex_platform::Services;
use bex_settings::DataFolder;
use bex_ui::{Theme, ThemeChoice, gallery::Gallery};
use bex_workbench::{
    SavedFiles, ShellLayout, WindowRequest, init_addresses, init_saved, open_window,
};
use gpui::{
    App, AppContext as _, Application, Bounds, QuitMode, TitlebarOptions, Window, WindowBounds,
    WindowOptions, px, size,
};

fn main() {
    let started = Instant::now();
    logging::init();
    // Read while Windows and GPUI get ready, so that nobody waits for it.
    let saved = std::thread::Builder::new()
        .name("bex-saved".into())
        .spawn(|| SavedFiles::read(&DataFolder::open()));
    log::info!("Bex {} starting", env!("CARGO_PKG_VERSION"));
    let gallery = std::env::args()
        .skip(1)
        .any(|argument| argument == "--gallery");
    let application = match application() {
        Ok(application) => application,
        Err(error) => {
            // There is no window to say it in.
            log::error!("cannot start: {error:#}");
            std::process::exit(1);
        }
    };
    application
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            log::debug!("platform ready after {:?}", started.elapsed());
            Theme::init(theme_choice(), cx);
            #[cfg(windows)]
            system_look::follow(cx);
            if gallery {
                open_gallery(cx);
            } else {
                let saved = saved.ok().and_then(|reading| reading.join().ok());
                open_workbench(started, saved, cx);
            }
        });
}

/// `BEX_THEME`, or what Windows says.
fn theme_choice() -> ThemeChoice {
    std::env::var("BEX_THEME")
        .map(|choice| ThemeChoice::parse(&choice))
        .unwrap_or_default()
}

fn open_workbench(started: Instant, saved: Option<SavedFiles>, cx: &mut App) {
    bex_workbench::init(cx);
    if let Some(saved) = saved {
        init_saved(saved, cx);
    }
    let backends = Backends::new();
    bex_platform::register_disks(&backends);
    init_addresses(backends, Services::new().places, cx);
    placeholder::init(cx);
    let layout = std::env::var("BEX_LAYOUT").unwrap_or_default();
    if !layout.is_empty() {
        ShellLayout::update(cx, |shell| {
            for word in layout.split(',') {
                match word.trim() {
                    "side" => shell.side_tabs = true,
                    "collapsed" => (shell.side_tabs, shell.tabs_collapsed) = (true, true),
                    "preview" => shell.preview = true,
                    other => log::warn!("BEX_LAYOUT: {other:?} is not known"),
                }
            }
        });
    }
    let opening = open_window(WindowRequest::default(), cx);
    cx.spawn(async move |cx| {
        let window = match opening.await {
            Ok(window) => window,
            Err(error) => {
                log::error!("could not open the first window: {error:#}");
                cx.update(|cx| cx.quit());
                return;
            }
        };
        window
            .update(cx, |_, window, _| log_first_frame(started, window))
            .ok();
    })
    .detach();
}

/// Writes how long the start took. GPUI shows a window only after its first frame, so this is when the person sees it.
fn log_first_frame(started: Instant, window: &Window) {
    window.on_next_frame(move |_, _| {
        log::info!(
            "first frame {} ms after main",
            started.elapsed().as_millis()
        );
    });
}

fn open_gallery(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Control gallery - Bex".into()),
            ..TitlebarOptions::default()
        }),
        ..WindowOptions::default()
    };
    cx.open_window(options, |window, cx| cx.new(|cx| Gallery::new(window, cx)))
        .detach();
}

#[cfg(windows)]
fn application() -> anyhow::Result<Application> {
    let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
    Ok(Application::with_platform(std::rc::Rc::new(platform)))
}

/// For development on the Mac. Bex is a Windows program.
#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps, reason = "it can fail on Windows")]
fn application() -> anyhow::Result<Application> {
    Ok(gpui_platform::application())
}
