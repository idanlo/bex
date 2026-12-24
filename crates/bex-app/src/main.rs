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
//! | `BEX_PERF` | `1` writes the times of the start and of opening folders to the log |
//! | `BEX_THEME` | `light` or `dark` instead of what the settings say |
//! | `BEX_LAYOUT` | Instead of the settings, with commas between: `top` or `side`, `collapsed` for side tabs without names, `preview` for the preview pane |
//!
//! What a variable asks for holds for this run and is not saved.
#![windows_subsystem = "windows"]

mod look;
mod services;

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use bex_browser::Ahead;
use bex_core::Location;
use bex_settings::{DataFolder, FolderViews, Store, logger, perf};
use bex_ui::{Theme, ThemeChoice, gallery::Gallery};
use bex_workbench::{
    SavedFiles, ShellLayout, TabRequest, WindowRequest, for_this_run, init_saved, open_window,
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
    let services = Services::new(folder.journal());
    // The disk is asked while GPUI starts, and the main thread does not wait for either.
    let (saved, kept) = read_saved(folder, services.clone());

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
            look::follow(services.platform.system.clone(), cx);
            cx.spawn(async move |cx| {
                // It is only cancelled when the thread could not start. The defaults work too.
                let (Saved { files, views }, mut ahead) = saved.await.unwrap_or_else(|_| {
                    let nothing = Saved {
                        files: SavedFiles::default(),
                        views: Store::in_memory(FolderViews::default()),
                    };
                    (nothing, Ahead::default())
                });
                // Most folders have been read by now. The window then opens with its rows, and not empty.
                let at_most = cx.background_executor().timer(FIRST_ROWS);
                ahead.first_rows(at_most).await;
                cx.update(|cx| {
                    init_saved(files, cx);
                    apply_variables(cx);
                    if gallery {
                        open_gallery(cx);
                    } else {
                        open_workbench(services, views, ahead, cx);
                    }
                });
            })
            .detach();
        });
    // No window is left that could freeze.
    if let Some(saved) = kept.get() {
        saved.files.flush();
        saved.views.flush();
    }
    log::info!("Bex is done");
    logger::flush();
}

/// What is read from the data folder at the start.
#[derive(Clone)]
struct Saved {
    files: SavedFiles,
    /// The view of each folder.
    views: Store<FolderViews>,
}

/// The window waits so long for the first rows of its folder. A slow folder shows up in a window that is there.
const FIRST_ROWS: Duration = Duration::from_millis(20);

/// Reads the settings and the state on a thread of its own, and starts reading the first folder with them. They are for
/// the window; the other handle is for the end.
fn read_saved(
    folder: DataFolder,
    services: Services,
) -> (oneshot::Receiver<(Saved, Ahead)>, Arc<OnceLock<Saved>>) {
    let (sender, saved) = oneshot::channel();
    let kept = Arc::new(OnceLock::new());
    let keep = kept.clone();
    let spawned = std::thread::Builder::new()
        .name("bex-start".into())
        .spawn(move || {
            let read = || Saved {
                files: SavedFiles::read(&folder),
                views: folder.store(),
            };
            let saved = keep.get_or_init(read).clone();
            perf::mark("settings read");
            let (ahead, find_places) = Ahead::start(
                &services.platform,
                &services.folders,
                &saved.files.settings(),
                &saved.views.get(),
                named_places().next().as_ref(),
            );
            // Nobody waits any more when Bex could not start.
            sender.send((saved, ahead)).ok();
            find_places();
            perf::mark("drives known");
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

fn open_workbench(services: Services, views: Store<FolderViews>, ahead: Ahead, cx: &mut App) {
    bex_browser::init(services.browser(views, cx), ahead, cx);
    let request = WindowRequest {
        tabs: folders_to_open(cx),
        ..WindowRequest::default()
    };
    let opening = open_window(request, cx);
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

/// The folders named on the command line.
fn named_places() -> impl Iterator<Item = Location> {
    std::env::args()
        .skip(1)
        .filter(|argument| !argument.starts_with("--"))
        .filter_map(|argument| match Location::parse(&argument) {
            Ok(location) => Some(location),
            Err(error) => {
                log::warn!("{argument:?} is not a place: {error:?}");
                None
            }
        })
}

/// A tab for each folder named on the command line. None: the window opens with the default tab.
fn folders_to_open(cx: &App) -> Vec<TabRequest> {
    named_places()
        .filter_map(|location| TabRequest::for_location(&location, cx))
        .collect()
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
