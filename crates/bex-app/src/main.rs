//! The `bex` binary: wiring, manifest, icon, command line.
//!
//! It starts the platform, gives every crate its `init`, and opens the first window. It holds no features.
//!
//! | Argument | |
//! | --- | --- |
//! | `--gallery` | Opens the control gallery of `bex-ui` instead of a window |
//! | `--preview <folder>` | Opens a plain list of that folder with the preview pane and Quick Look, to try the previews |
//!
//! | Variable | |
//! | --- | --- |
//! | `BEX_DATA_DIR` | Where settings and logs go. `%LOCALAPPDATA%\Bex` when it is not set |
//! | `BEX_LOG` | `error`, `warn`, `info`, `debug` or `trace`. `info` when it is not set |
//! | `BEX_PERF` | `1` writes the times of the start and of opening folders to the log |
//! | `BEX_THEME` | `light` or `dark` instead of what the settings say |
//! | `BEX_LAYOUT` | Instead of the settings, with commas between: `top` or `side`, `collapsed` for side tabs without names, `preview` for the preview pane |
//!
//! What a variable asks for holds for this run and is not saved.
#![windows_subsystem = "windows"]

mod look;
mod navigation;
mod placeholder;
mod services;

use std::sync::{Arc, OnceLock};

use bex_settings::{DataFolder, logger, perf};
use bex_ui::{Theme, ThemeChoice, gallery::Gallery};
use bex_workbench::{
    SavedFiles, ShellLayout, WindowRequest, for_this_run, init_saved, open_window,
};
use futures::channel::oneshot;
use gpui::{
    App, AppContext as _, Application, Bounds, QuitMode, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};

use crate::services::Services;

fn main() {
    bex_platform::process::init();
    let folder = DataFolder::open();
    logger::init(&folder);
    perf::init(bex_platform::process::age());
    log::info!("Bex {} starting", env!("CARGO_PKG_VERSION"));
    perf::mark("main");
    let gallery = std::env::args()
        .skip(1)
        .any(|argument| argument == "--gallery");
    let previews = std::env::args_os()
        .skip_while(|argument| argument != "--preview")
        .nth(1);
    // The disk is asked while GPUI starts, and the main thread does not wait for either.
    let (saved, kept) = read_saved(folder);

    let application = match application() {
        Ok(application) => application,
        Err(error) => {
            // There is no window to say it in.
            log::error!("cannot start: {error:#}");
            logger::flush();
            std::process::exit(1);
        }
    };
    application
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            perf::mark("GPUI ready");
            Theme::init(ThemeChoice::System, cx);
            bex_workbench::init(cx);
            let services = Services::new();
            look::follow(services.platform.system.clone(), cx);
            cx.spawn(async move |cx| {
                // It is only cancelled when the thread could not start. The defaults work too.
                let saved = saved.await.unwrap_or_default();
                cx.update(|cx| {
                    init_saved(saved, cx);
                    apply_variables(cx);
                    if gallery {
                        open_gallery(cx);
                    } else if let Some(folder) = previews {
                        init_previews(&services, cx);
                        bex_preview_ui::demo::open(folder.into(), cx);
                    } else {
                        open_workbench(services, cx);
                    }
                });
            })
            .detach();
        });
    // No window is left that could freeze.
    if let Some(saved) = kept.get() {
        saved.flush();
    }
    log::info!("Bex is done");
    logger::flush();
}

/// Reads the settings and the state on a thread of its own. They are for the window; the other handle is for the end.
fn read_saved(folder: DataFolder) -> (oneshot::Receiver<SavedFiles>, Arc<OnceLock<SavedFiles>>) {
    let (sender, saved) = oneshot::channel();
    let kept = Arc::new(OnceLock::new());
    let keep = kept.clone();
    let spawned = std::thread::Builder::new()
        .name("bex-start".into())
        .spawn(move || {
            let files = keep.get_or_init(|| SavedFiles::read(&folder)).clone();
            perf::mark("settings read");
            // Nobody waits any more when Bex could not start.
            sender.send(files).ok();
        });
    if let Err(error) = spawned {
        log::error!("cannot read the settings: {error}");
    }
    (saved, kept)
}

/// `BEX_THEME` and `BEX_LAYOUT`.
fn apply_variables(cx: &mut App) {
    for_this_run(cx, |cx| {
        if let Ok(choice) = std::env::var("BEX_THEME") {
            Theme::set_choice(ThemeChoice::parse(&choice), cx);
        }
        let layout = std::env::var("BEX_LAYOUT").unwrap_or_default();
        ShellLayout::update(cx, |shell| {
            for word in layout.split(',').map(str::trim) {
                match word {
                    "" => {}
                    "top" => shell.side_tabs = false,
                    "side" => (shell.side_tabs, shell.tabs_collapsed) = (true, false),
                    "collapsed" => (shell.side_tabs, shell.tabs_collapsed) = (true, true),
                    "preview" => shell.preview = true,
                    other => log::warn!("BEX_LAYOUT: {other:?} is not known"),
                }
            }
        });
    });
}

/// The preview pane and Quick Look. The placeholder tabs of a normal start have a Quick Look of their own; once they are
/// gone, this belongs into `open_workbench`.
fn init_previews(services: &Services, cx: &mut App) {
    let environment = bex_preview_ui::Environment {
        backends: services.backends.clone(),
        services: services.platform.clone(),
    };
    bex_preview_ui::init(environment, cx);
}

fn open_workbench(services: Services, cx: &mut App) {
    let places = navigation::init(&services.platform, cx);
    placeholder::init(services, places, cx);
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
        perf::mark("window created");
        // GPUI shows a window only after its first frame, so this is when the person sees it.
        window
            .update(cx, |_, window, _| {
                window.on_next_frame(|_, _| perf::mark("first frame"));
            })
            .ok();
    })
    .detach();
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
