//! The `bex` binary: wiring, manifest, icon, command line.
//!
//! It starts the platform, gives every crate its `init`, and opens the first window. It holds no features.
//!
//! | Argument | |
//! | --- | --- |
//! | `--gallery` | Opens the control gallery of `bex-ui` instead of a window |
//! | a path | Opens that folder, or the folder of that file, in front of the tabs from last time |
//! | `--from-windows` | Before a path: Windows started Bex for a folder that another program opens, which may also say which file to select |
//! | `--win-e=on`, `--win-e=off`, `--folders=on`, `--folders=off`, `--restore-windows` | For an installer, without a window: see [`switches`] |
//!
//! | `--version` | Writes the version and ends, without a window. An older Bex asks a new `bex.exe` before it takes its place |
//! | `--restarted=<process id>` | Bex starts itself so after an update: it waits until that process has ended, and opens its tabs |
//!
//! When Bex runs already, it opens the tab or the window, and this process ends.
//!
//! | Variable | |
//! | --- | --- |
//! | `BEX_DATA_DIR` | Where settings and logs go. `%LOCALAPPDATA%\Bex` when it is not set |
//! | `BEX_LOG` | `error`, `warn`, `info`, `debug` or `trace`. `info` when it is not set |
//! | `BEX_PERF` | `1` writes the times of the start and of opening folders to the log |
//! | `BEX_THEME` | `light` or `dark` instead of what the settings say |
//! | `BEX_LAYOUT` | Instead of the settings, with commas between: `top` or `side`, `collapsed` for side tabs without names, `preview` or `no-preview` for the preview pane, `no-offer` to start without the card of the first start |
//! | `BEX_NO_EARLY_WINDOW` | `1` starts without the empty window that is there before Bex can draw, for measuring |
//! | `BEX_NO_BOX` | `1` shows no message box when no window can be opened, for scripts. The log and the exit code 1 say it |
//! | `BEX_NO_A11Y` | `1` starts Bex without its elements for screen readers and test tools, to measure speed. Obeyed only together with `BEX_DATA_DIR`. Such a program makes every picture dearer once it has asked, see `docs/testing/vm.md` |
//! | `BEX_STORAGE` | A place, for tests: a tab in front shows what takes up space there |
//!
//! What a variable asks for holds for this run and is not saved.
#![windows_subsystem = "windows"]

mod early_window;
mod front;
#[cfg(test)]
mod guide;
mod look;
mod no_window;
mod notices;
mod place;
mod previewed;
mod services;
mod switches;
mod tabs;
mod update;

#[cfg(any(windows, test))]
use std::ffi::OsStr;
use std::{
    cell::OnceCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, OnceLock},
    time::Duration,
};

use bex_browser::Ahead;
use bex_core::{Location, path::LocalPath};
use bex_platform::{
    instance::{Done, Instance, Listener},
    win_e::{Dead, FROM_WINDOWS, Followed, Switch},
};
use bex_settings::{Connections, DataFolder, FolderViews, Store, logger, perf};
use bex_ui::{Theme, ThemeChoice, gallery::Gallery};
use bex_workbench::{
    LaunchRequest, Offer, OpenIn, OverlayStack, SavedFiles, ShellLayout, for_this_run,
    init_addresses, init_offer, init_saved, look_for_offer, look_for_offer_again, no_more_offers,
    offer_late, open_launched, open_session, show_last_window,
};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{
    App, AppContext as _, Application, Bounds, QuitMode, Task, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};

use crate::{no_window::Failure, services::Services};

fn main() {
    bex_platform::process::init();
    update::say_version_if_asked();
    bex_platform::process::leave_file_explorer_button();
    // Bex starts itself once more to draw some PDFs. That process ends in here.
    bex_preview::pdf::serve_if_asked();
    switches::change_if_asked();
    let folder = DataFolder::open();
    no_window::watch(&folder, || start(folder.clone()));
}

fn start(folder: DataFolder) {
    let gallery = std::env::args()
        .skip(1)
        .any(|argument| argument == "--gallery");
    let mut launch = LaunchRequest::new(
        std::env::args_os().skip(1),
        std::env::current_dir().ok().as_deref(),
    );
    if let Some(before) = bex_platform::process::takes_over_from() {
        bex_platform::process::take_front_from(before);
        // It writes its files at its end, and holds the name that says that Bex runs.
        bex_platform::process::wait_for_end(before, TAKE_OVER);
        launch.restarted = true;
    }
    let key = folder.path().to_string_lossy().into_owned();
    let selecting = Selecting::begin(&launch, &key);
    // Before the log: it belongs to the Bex that runs already.
    let listener = if gallery {
        None
    } else {
        match Instance::claim(&key, &launch.to_bytes()) {
            Instance::First(listener) => Some(listener),
            Instance::Forwarded => {
                if let Some(selecting) = selecting {
                    selecting.pass_on();
                }
                return;
            }
            Instance::Alone => None,
        }
    };
    if let Some(selecting) = selecting {
        std::thread::spawn(|| selecting.pass_on());
    }
    if !gallery {
        early_window::open(&folder, !launch.open.is_empty());
    }
    logger::init(&folder);
    perf::init(bex_platform::process::age());
    log::info!("Bex {} starting", env!("CARGO_PKG_VERSION"));
    perf::mark("main");
    if !gallery {
        bex_platform::process::hold_until_first_frame(HOLD_BACK);
    }
    // The disk is asked while GPUI starts, and the main thread does not wait for either.
    let (journal, cache) = (folder.journal(), folder.cache());
    bex_platform::unfinished::keep_in(folder.path().join(UNFINISHED));
    let platform = bex_platform::Services::new();
    let (ready, kept) = read_files(folder, journal.clone(), platform.clone(), launch.clone());
    // For the end: parts of cancelled uploads are still being removed from their servers then.
    let s3 = Rc::<OnceCell<bex_s3::S3>>::default();
    let used = s3.clone();

    let application = match application() {
        Ok(application) => application,
        Err(error) => {
            log::error!("cannot start: {error:#}");
            // The next start then needn't wait for this one.
            #[allow(clippy::drop_non_drop, reason = "it is empty on the Mac")]
            drop(listener);
            no_window::end(&no_window::reason(&error));
        }
    };
    let failure = Failure::default();
    let failed = failure.clone();
    perf::mark("gpui: platform and fonts");
    application
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| {
            perf::mark("GPUI ready");
            Theme::init(ThemeChoice::System, cx);
            perf::mark("theme");
            bex_workbench::init(cx);
            bex_workbench::set_double_click_time(platform.system.double_click_time(), cx);
            front::follow(cx);
            early_window::follow(cx);
            look::follow(platform.system.clone(), cx);
            cx.spawn(async move |cx| {
                // It is only cancelled when the thread could not start. The defaults work too.
                let ready = ready.await;
                let (files, services, mut ahead, no_mica, mut offers) =
                    ready.unwrap_or_else(|_| {
                        let files = Files::default();
                        let services = Services::new(platform, files.connections.clone(), journal);
                        let no_mica = Some("nobody could ask");
                        let (_, no_offers) = mpsc::unbounded();
                        (files, services, Ahead::default(), no_mica, no_offers)
                    });
                // Most folders have been read by now. The window then opens with its rows, and not empty.
                let at_most = cx.background_executor().timer(FIRST_ROWS);
                ahead.first_rows(at_most).await;
                cx.update(|cx| {
                    used.set(services.s3.clone()).ok();
                    look::before_known(no_mica, cx);
                    init_saved(files.saved, cx);
                    apply_variables(cx);
                    perf::mark("saved state applied");
                    if gallery {
                        open_gallery(failed, cx);
                    } else {
                        ahead.hand_over(cx);
                        // Nobody waits for it. What isn't known yet comes below.
                        init_offer(offers.try_recv().unwrap_or(Offer::Nothing), cx);
                        let first =
                            open_workbench(&services, files.views, &cache, launch, failed, cx);
                        if let Some(listener) = listener {
                            open_for_others(listener, first, cx);
                        } else {
                            first.detach();
                        }
                    }
                });
                while let Some(offer) = offers.next().await {
                    cx.update(|cx| offer_late(offer, cx));
                }
                cx.update(no_more_offers);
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
    failure.end();
    log::info!("Bex is done");
    logger::flush();
}

/// "Show in folder" of another program: which file it wants to see comes after Bex was started for the folder.
struct Selecting {
    file: std::thread::JoinHandle<Option<PathBuf>>,
    key: String,
}

impl Selecting {
    fn begin(launch: &LaunchRequest, key: &str) -> Option<Self> {
        let by_windows = std::env::args_os().nth(1)? == FROM_WINDOWS;
        // `C:` without a backslash is another place than the drive's root.
        let folder = LocalPath::parse(launch.open.first().filter(|_| by_windows)?)?;
        let waiting = std::thread::Builder::new()
            .name("bex-select".into())
            .spawn(move || {
                bex_platform::show_in_folder::wait_for_selection(Path::new(&folder.to_string()))
            });
        Some(Self {
            file: waiting.ok()?,
            key: key.into(),
        })
    }

    /// Waits for the file and tells the Bex that has the window, as another start would. That can be this process. The
    /// folder has been sent before, so it is there first.
    fn pass_on(self) {
        if let Ok(Some(file)) = self.file.join() {
            Instance::claim(&self.key, &LaunchRequest::select(&file).to_bytes());
        }
    }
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

/// How long a Bex that takes over from itself waits for the one before. That one gives running copies five seconds to stop,
/// and shells and uploads two each.
const TAKE_OVER: Duration = Duration::from_secs(15);

/// Where in the data folder Bex writes down which files it has not finished.
const UNFINISHED: &str = "unfinished";

/// The window waits so long for the first rows of its folder. A slow folder shows up in a window that is there.
const FIRST_ROWS: Duration = Duration::from_millis(20);

/// The drives and the icons wait at most so long until the first window is shown. One that starts minimized never draws a
/// frame. It has to stay well below the five seconds that an icon may take.
const HOLD_BACK: Duration = Duration::from_secs(2);

/// What a thread of its own makes while GPUI starts: the files, the engines, the folder of the first tab, which is being
/// read already, why Windows draws no Mica, if it doesn't, and what the card of the first start says: at once or a
/// little later, and perhaps once more after the window is there.
type Ready = (
    Files,
    Services,
    Ahead,
    Option<&'static str>,
    mpsc::UnboundedReceiver<Offer>,
);

/// Starts that thread. The other handle is for the end of Bex.
fn read_files(
    folder: DataFolder,
    journal: PathBuf,
    platform: bex_platform::Services,
    launch: LaunchRequest,
) -> (oneshot::Receiver<Ready>, Arc<OnceLock<Files>>) {
    let (sender, ready) = oneshot::channel();
    let kept = Arc::new(OnceLock::new());
    let keep = kept.clone();
    let unfinished = folder.path().join(UNFINISHED);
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
            let (tell, offers) = mpsc::unbounded();
            let saved = files.saved.clone();
            let looking = find_offer(saved.clone(), launch.clone(), tell.clone());
            let services = Services::new(platform, files.connections.clone(), journal);
            let (ahead, find_places) = Ahead::start(
                &services.platform,
                &services.folders,
                &files.saved.settings(),
                &files.views.get(),
                first_folder(&files.saved, &launch).as_ref(),
            );
            // Nobody waits any more when Bex could not start.
            let no_mica = services.platform.system.no_mica();
            let ready = (files, services, ahead, no_mica, offers);
            sender.send(ready).ok();
            log::info!("{}", bex_platform::which_windows());
            bex_platform::process::wait_for_first_frame();
            find_places();
            perf::mark("drives known");
            // The window is there, and nobody waits for this thread.
            let dead = follow_move(Switch::WinE);
            follow_move(Switch::Folders);
            if let Some(looking) = looking
                && (looking.join().unwrap_or(false) || dead.is_some())
            {
                tell.unbounded_send(look_for_offer_again(&saved, &launch, dead))
                    .ok();
            }
            // Last, because it can wait long for a server.
            bex_platform::unfinished::tidy(&unfinished);
        });
    if let Err(error) = spawned {
        log::error!("cannot read the settings: {error}");
    }
    (ready, kept)
}

/// Says why the `bex.exe` that is opened can't be started, if it can't and this one didn't take its place.
fn follow_move(switch: Switch) -> Option<Dead> {
    let followed = switch.follow_move().unwrap_or_else(|error| {
        log::warn!("{switch:?}: {error}");
        Followed::Nothing
    });
    match followed {
        Followed::Taken => {
            log::info!("{switch:?} opens this bex.exe now: the one before is gone");
            None
        }
        Followed::Dead(dead) => {
            let why = match dead {
                Dead::Gone => "is gone",
                Dead::Away => "can't be reached",
            };
            log::info!("{switch:?} opens another bex.exe, which {why}");
            Some(dead)
        }
        Followed::Nothing => None,
    }
}

/// Finds out what the card of the first start says, on a thread that nobody waits for before the first frame: a drive can
/// take its time to say its name. The thread answers whether it has to be asked again when Win+E has followed a move.
fn find_offer(
    saved: SavedFiles,
    launch: LaunchRequest,
    tell: mpsc::UnboundedSender<Offer>,
) -> Option<std::thread::JoinHandle<bool>> {
    if layout_words().iter().any(|word| word == "no-offer") {
        tell.unbounded_send(Offer::Off).ok();
        return None;
    }
    let looking = std::thread::Builder::new()
        .name("bex-offer".into())
        .spawn(move || {
            let offer = look_for_offer(&saved, &launch);
            perf::mark("offer known");
            let again = offer == Offer::Later;
            tell.unbounded_send(offer).ok();
            again
        });
    looking
        .inspect_err(|error| log::warn!("cannot look who has Win+E: {error}"))
        .ok()
}

/// What the tab in front will show: the folder Bex is started for, or the one from last time. A wrong guess costs one
/// listing that nobody looks at.
fn first_folder(saved: &SavedFiles, launch: &LaunchRequest) -> Option<Location> {
    if let Some(place) = launch.open.last() {
        return Location::parse(place).ok();
    }
    if !launch.restarted && !saved.settings().reopen_tabs {
        return None;
    }
    let state = saved.state();
    let window = state.windows.last()?;
    let tab = window.tabs.get(window.active)?;
    let place = tab.location.as_ref()?;
    (tab.kind == bex_browser::KIND).then(|| place.0.clone())
}

/// The words of `BEX_LAYOUT`.
fn layout_words() -> Vec<String> {
    let layout = std::env::var("BEX_LAYOUT").unwrap_or_default();
    layout.split(',').map(|word| word.trim().into()).collect()
}

/// `BEX_THEME` and `BEX_LAYOUT`.
fn apply_variables(cx: &mut App) {
    for_this_run(cx, |cx| {
        if let Ok(choice) = std::env::var("BEX_THEME") {
            Theme::set_choice(ThemeChoice::parse(&choice), cx);
        }
        ShellLayout::update(cx, |shell| {
            for word in layout_words() {
                match word.as_str() {
                    // It was heard when the settings were read.
                    "" | "no-offer" => {}
                    "top" => shell.side_tabs = false,
                    "side" => (shell.side_tabs, shell.tabs_collapsed) = (true, false),
                    "collapsed" => (shell.side_tabs, shell.tabs_collapsed) = (true, true),
                    "preview" => shell.preview = true,
                    "no-preview" => shell.preview = false,
                    other => log::warn!("BEX_LAYOUT: {other:?} is not known"),
                }
            }
        });
    });
}

/// Opens a tab or a window for every further start of `bex.exe`: Win+E starts it at each press, when the person has asked for that
/// in the settings.
fn open_for_others(listener: Listener, first: Task<()>, cx: &mut App) {
    let (sender, mut starts) = mpsc::unbounded::<(Vec<u8>, Done)>();
    listener.serve(move |message, done| {
        // The receiver is gone only when Bex is closing. The other one then opens its own window.
        sender.unbounded_send((message, done)).ok();
    });
    let (sender, mut launches) = mpsc::unbounded::<LaunchRequest>();
    cx.spawn(async move |_| {
        while let Some((message, done)) = starts.next().await {
            // From here on there will be a window. The other process has passed its right to the front on already, so it
            // need not stay for it: twenty presses of Win+E would be twenty processes that wait for each other.
            done.accept();
            done.done();
            let launch = LaunchRequest::from_bytes(&message).unwrap_or_default();
            sender.unbounded_send(launch).ok();
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        first.await;
        loop {
            // Whoever pressed again before there was anything to see wanted one window, and has it now.
            let (mut next, mut again) = (None, false);
            while let Ok(launch) = launches.try_recv() {
                if !launch.open.is_empty() {
                    next = Some(launch);
                    break;
                }
                again = true;
            }
            let launch = match next {
                Some(launch) => launch,
                None => {
                    if again {
                        // The key press took the right to the front from the window that was just opened. The process
                        // that it started has given it back.
                        cx.update(show_last_window);
                    }
                    match launches.next().await {
                        Some(launch) => launch,
                        None => break,
                    }
                }
            };
            cx.update(|cx| open_launched(launch, cx)).await;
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
    // In front of the licences in Settings, About.
    update::init(cx);
    notices::init(services, cx);
}

/// Opens the windows of last time. The task ends when the first one is there. If none comes, Bex ends, and `failed` says why.
fn open_workbench(
    services: &Services,
    views: Store<FolderViews>,
    cache: &Path,
    launch: LaunchRequest,
    failed: Failure,
    cx: &mut App,
) -> Task<()> {
    init_features(services, views, cache, cx);
    perf::mark("features ready");
    let opening = open_session(launch, cx);
    cx.spawn(async move |cx| {
        let window = match opening.await {
            Ok(window) => window,
            Err(error) => {
                log::error!("could not open the first window: {error:#}");
                failed.set(&error);
                cx.update(|cx| cx.quit());
                return;
            }
        };
        perf::mark("window created");
        window
            .update(cx, |_, window, cx| {
                window.on_next_frame(|_, cx| {
                    // GPUI is only about to draw now. With an empty file cache the window came half a second later.
                    perf::mark("first frame");
                    // It hands this frame to Windows and shows the window before it takes the next task. Whatever else is
                    // let go before that competes with the first picture.
                    cx.spawn(async move |_| {
                        perf::mark("window shown");
                        no_window::a_window_is_here();
                        bex_platform::process::first_frame_is_here();
                    })
                    .detach();
                });
                let storage = std::env::var("BEX_STORAGE").unwrap_or_default();
                if let Ok(place) = Location::parse(&storage) {
                    // Here the workbench is being updated, and a new tab updates it too.
                    window.defer(cx, |window, cx| {
                        bex_storage_ui::show(place, OpenIn::NewTab, window, cx);
                    });
                }
            })
            .ok();
        cx.update(update::begin);
    })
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
    bex_preview_ui::provide_open(
        |tab, item, window, cx| {
            let Ok(tab) = tab.view().downcast::<bex_browser::FilesTab>() else {
                return false;
            };
            tab.update(cx, |tab, cx| tab.open_item(item, window, cx));
            true
        },
        cx,
    );
    bex_preview_ui::provide_select(
        |tab, item, _, cx| {
            let Ok(tab) = tab.view().downcast::<bex_browser::FilesTab>() else {
                return false;
            };
            tab.update(cx, |tab, cx| tab.go_to_item(&item, cx))
        },
        cx,
    );
    bex_preview_ui::provide_status(bex_browser::say, cx);
    bex_preview_ui::provide_drag(
        |tab, item, window, cx| {
            let Ok(tab) = tab.view().downcast::<bex_browser::FilesTab>() else {
                return false;
            };
            tab.update(cx, |tab, cx| {
                tab.drag_from_archive(vec![item.location], window, cx);
            });
            true
        },
        cx,
    );
    bex_preview_ui::provide_row_tabs(previewed::Lists, cx);
}

fn open_gallery(failed: Failure, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Control gallery - Bex".into()),
            ..TitlebarOptions::default()
        }),
        ..WindowOptions::default()
    };
    let opening = cx.open_window(options, |window, cx| {
        // Its menus open in there, as in the real window.
        let overlays = OverlayStack::of(window, cx);
        cx.new(|cx| Gallery::new(window, cx).overlays(overlays))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok(_) => no_window::a_window_is_here(),
        Err(error) => {
            log::error!("could not open the gallery: {error:#}");
            failed.set(&error);
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

#[cfg(windows)]
fn application() -> anyhow::Result<Application> {
    let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
    let platform = std::rc::Rc::new(platform);
    Ok(if without_accessibility() {
        Application::new_inaccessible(platform)
    } else {
        Application::with_platform(platform)
    })
}

/// `BEX_NO_A11Y`.
#[cfg(windows)]
fn without_accessibility() -> bool {
    let switch = std::env::var_os("BEX_NO_A11Y");
    let without = is_measuring_run(
        switch.as_deref(),
        std::env::var_os("BEX_DATA_DIR").as_deref(),
    );
    if without {
        log::warn!("BEX_NO_A11Y: no screen reader and no test tool can read this Bex");
    } else if switch.is_some() {
        log::warn!("BEX_NO_A11Y is not obeyed: that takes the value 1, and BEX_DATA_DIR too");
    }
    without
}

/// Whether to start without accessibility. The switch alone is not enough: set for a whole PC by mistake, it would leave a
/// blind person with a Bex that says nothing and no way to find out why. A test run always has a data folder of its own.
#[cfg(any(windows, test))]
fn is_measuring_run(switch: Option<&OsStr>, data_folder: Option<&OsStr>) -> bool {
    switch.is_some_and(|value| value == "1") && data_folder.is_some_and(|dir| !dir.is_empty())
}

/// For development on the Mac. Bex is a Windows program.
#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps, reason = "it can fail on Windows")]
fn application() -> anyhow::Result<Application> {
    Ok(gpui_platform::application())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without this, a variable set for a whole PC makes every Bex there silent for a screen reader.
    #[test]
    fn accessibility_goes_off_only_in_a_test_run() {
        let off = |switch: Option<&str>, folder: Option<&str>| {
            is_measuring_run(switch.map(OsStr::new), folder.map(OsStr::new))
        };
        let folder = Some(r"C:\dev\run\x\data");
        assert!(off(Some("1"), folder));
        assert!(!off(Some("1"), None));
        assert!(!off(Some("1"), Some("")));
        for other in [None, Some(""), Some("0"), Some("true")] {
            assert!(!off(other, folder), "{other:?}");
        }
    }
}
