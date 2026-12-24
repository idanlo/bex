//! The `bex` binary: wiring, manifest, icon, command line.
//!
//! It starts the platform, gives every crate its `init`, and opens the first window. It holds no features.
//!
//! | Argument | |
//! | --- | --- |
//! | `--gallery` | Opens the control gallery of `bex-ui` instead of a window |
//! | a path | Opens that folder, or the folder of that file, in front of the tabs from last time |
//!
//! When Bex runs already, it opens the window and this process ends.
//!
//! | Variable | |
//! | --- | --- |
//! | `BEX_DATA_DIR` | Where settings and logs go. `%LOCALAPPDATA%\Bex` when it is not set |
//! | `BEX_LOG` | `error`, `warn`, `info`, `debug` or `trace`. `info` when it is not set |
//! | `BEX_PERF` | `1` writes the times of the start and of opening folders to the log |
//! | `BEX_THEME` | `light` or `dark` instead of what the settings say |
//! | `BEX_LAYOUT` | Instead of the settings, with commas between: `top` or `side`, `collapsed` for side tabs without names, `preview` for the preview pane |
//! | `BEX_STORAGE` | A place, for tests: a tab in front shows what takes up space there |
//!
//! What a variable asks for holds for this run and is not saved.
#![windows_subsystem = "windows"]

#[cfg(test)]
mod guide;
mod look;
mod place;
mod services;
mod tabs;

use std::{
    cell::OnceCell,
    path::Path,
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

use bex_core::Location;
use bex_platform::instance::{Done, Instance, Listener};
use bex_settings::{Connections, DataFolder, FolderViews, Store, logger, perf};
use bex_ui::{Theme, ThemeChoice, gallery::Gallery};
use bex_workbench::{
    LaunchRequest, OpenIn, OverlayStack, SavedFiles, ShellLayout, for_this_run, init_addresses,
    init_saved, open_launched, open_session,
};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{
    App, AppContext as _, Application, Bounds, QuitMode, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};

use crate::services::Services;

fn main() {
    bex_platform::process::init();
    // Bex starts itself once more to draw some PDFs. That process ends in here.
    bex_preview::pdf::serve_if_asked();
    let folder = DataFolder::open();
    let gallery = std::env::args()
        .skip(1)
        .any(|argument| argument == "--gallery");
    let launch = LaunchRequest::new(
        std::env::args_os().skip(1),
        std::env::current_dir().ok().as_deref(),
    );
    // Before the log: it belongs to the Bex that runs already.
    let listener = if gallery {
        None
    } else {
        match Instance::claim(&folder.path().to_string_lossy(), &launch.to_bytes()) {
            Instance::First(listener) => Some(listener),
            Instance::Forwarded => return,
            Instance::Alone => None,
        }
    };
    logger::init(&folder);
    perf::init(bex_platform::process::age());
    log::info!("Bex {} starting", env!("CARGO_PKG_VERSION"));
    perf::mark("main");
    // The disk is asked while GPUI starts, and the main thread does not wait for either.
    let (journal, cache) = (folder.journal(), folder.cache());
    let (files, kept) = read_files(folder);
    // For the end: parts of cancelled uploads are still being removed from their servers then.
    let s3 = Rc::<OnceCell<bex_s3::S3>>::default();
    let used = s3.clone();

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
            let platform = bex_platform::Services::new();
            look::follow(platform.system.clone(), cx);
            cx.spawn(async move |cx| {
                // It is only cancelled when the thread could not start. The defaults work too.
                let files = files.await.unwrap_or_default();
                cx.update(|cx| {
                    let services = Services::new(platform, files.connections, journal);
                    used.set(services.s3.clone()).ok();
                    init_saved(files.saved, cx);
                    apply_variables(cx);
                    if gallery {
                        open_gallery(cx);
                    } else {
                        open_workbench(&services, files.views, &cache, launch, cx);
                        if let Some(listener) = listener {
                            open_for_others(listener, cx);
                        }
                    }
                });
            })
            .detach();
        });
    // No window is left that could freeze.
    if let Some(files) = kept.get() {
        files.saved.flush();
        files.connections.flush();
        files.views.flush();
    }
    bex_terminal_ui::wait_for_shells(Duration::from_secs(2));
    if s3
        .get()
        .is_some_and(|s3| !s3.settle(Duration::from_secs(2)))
    {
        log::warn!("parts of cancelled uploads stay on their S3 servers");
    }
    log::info!("Bex is done");
    logger::flush();
}

/// The files of the data folder that are read before the first window. The defaults are kept in memory only.
#[derive(Clone)]
struct Files {
    saved: SavedFiles,
    connections: Store<Connections>,
    /// The view of each folder.
    views: Store<FolderViews>,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            saved: SavedFiles::default(),
            connections: Store::in_memory(Connections::default()),
            views: Store::in_memory(FolderViews::default()),
        }
    }
}

/// Reads them on a thread of its own. They are for the window; the other handle is for the end.
fn read_files(folder: DataFolder) -> (oneshot::Receiver<Files>, Arc<OnceLock<Files>>) {
    let (sender, files) = oneshot::channel();
    let kept = Arc::new(OnceLock::new());
    let keep = kept.clone();
    let read = move || Files {
        saved: SavedFiles::read(&folder),
        connections: folder.store(),
        views: folder.store(),
    };
    let spawned = std::thread::Builder::new()
        .name("bex-start".into())
        .spawn(move || {
            let files = keep.get_or_init(read).clone();
            perf::mark("settings read");
            // Nobody waits any more when Bex could not start.
            sender.send(files).ok();
        });
    if let Err(error) = spawned {
        log::error!("cannot read the settings: {error}");
    }
    (files, kept)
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

/// Opens a window for every further start of `bex.exe`.
fn open_for_others(listener: Listener, cx: &mut App) {
    let (sender, mut starts) = mpsc::unbounded::<(Vec<u8>, Done)>();
    listener.serve(move |message, done| {
        // The receiver is gone only when Bex is closing. The other one then opens its own window.
        sender.unbounded_send((message, done)).ok();
    });
    cx.spawn(async move |cx| {
        while let Some((message, done)) = starts.next().await {
            let launch = LaunchRequest::from_bytes(&message).unwrap_or_default();
            cx.update(|cx| open_launched(launch, cx)).await;
            done.done();
        }
    })
    .detach();
}

/// Starts every part of the window and connects them. The order matters: see each line.
fn init_features(services: &Services, views: Store<FolderViews>, cache: &Path, cx: &mut App) {
    init_addresses(
        services.backends.clone(),
        services.platform.places.clone(),
        cx,
    );
    // Before the Files tab: where both have a command, that tab's own is the better one, and the last one counts.
    bex_ops_ui::init(&services.platform, &services.operations, cx);
    init_previews(services, cx);
    bex_browser::init(services.browser(views, cx), cx);
    bex_browser::set_operations_ui(|job, window, cx| bex_ops_ui::follow(job, window, cx), cx);
    bex_browser::set_quick_look(
        |_, window, cx| bex_preview_ui::toggle_quick_look(window, cx),
        cx,
    );
    tabs::init(services, cache, cx);
}

fn open_workbench(
    services: &Services,
    views: Store<FolderViews>,
    cache: &Path,
    launch: LaunchRequest,
    cx: &mut App,
) {
    init_features(services, views, cache, cx);
    let opening = open_session(launch, cx);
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
            .update(cx, |_, window, cx| {
                window.on_next_frame(|_, _| perf::mark("first frame"));
                let storage = std::env::var("BEX_STORAGE").unwrap_or_default();
                if let Ok(place) = Location::parse(&storage) {
                    // Here the workbench is being updated, and a new tab updates it too.
                    window.defer(cx, |window, cx| {
                        bex_storage_ui::show(place, OpenIn::NewTab, window, cx);
                    });
                }
            })
            .ok();
    })
    .detach();
}

/// The preview pane and Quick Look, and what the Files tab has next to the selected file, to load that ahead.
fn init_previews(services: &Services, cx: &mut App) {
    let environment = bex_preview_ui::Environment {
        backends: services.backends.clone(),
        services: services.platform.clone(),
    };
    bex_preview_ui::init(environment, cx);
    bex_preview_ui::provide_neighbours(
        |tab, offset, cx| {
            let tab = tab.view().downcast::<bex_browser::FilesTab>().ok()?;
            tab.read(cx).neighbour(offset)
        },
        cx,
    );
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
    cx.open_window(options, |window, cx| {
        // Its menus open in there, as in the real window.
        let overlays = OverlayStack::of(window, cx);
        cx.new(|cx| Gallery::new(window, cx).overlays(overlays))
    })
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
