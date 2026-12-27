//! Windows and tabs from last time, and what a second start of Bex asks for.
//!
//! The open windows are written into [`AppState`] shortly after they change, so that they also come back after a crash.
//! Nothing here looks at a disk: a tab is remembered as a place, and whether that exists is found out by the tab once it
//! is in front.

use std::{ffi::OsString, path::Path, time::Duration};

use bex_core::Location;
use bex_platform::win_e::FROM_WINDOWS;
use bex_platform::{Owner, is_on_another_desktop};
use bex_settings::{Place, TabState, WindowState};
use gpui::{
    AnyWindowHandle, App, AsyncApp, Bounds, Context, DisplayId, Entity, Global, Pixels,
    Subscription, Task, Window, WindowBounds, WindowId, point, px, size,
};
use serde::{Deserialize, Serialize};

use crate::{
    AppSettings, AppState, Destination, OpenIn, TabEvent, TabHandle, TabRequest, WindowRequest,
    Workbench, WorkbenchEvent,
    addresses::Addresses,
    open_window,
    window::{beside, open},
};

/// Dragging a window or a splitter changes something with every frame. This long after the first change all is written.
const SETTLE: Duration = Duration::from_millis(300);
/// How much of a title bar has to be on a screen for the window to be within reach.
const GRIP: (f32, f32) = (80., 24.);
/// How long the first window waits to hear whether the argument of `bex.exe` is a file or a folder.
const LAUNCH_PATIENCE: Duration = Duration::from_millis(100);

/// Follows the windows of this process.
#[derive(Default)]
struct Session {
    /// The open windows, the one that was in front last at the end.
    windows: Vec<(WindowId, AnyWindowHandle, WindowState)>,
    saving: Option<Task<()>>,
    /// Of the windows that are there already when Bex starts, those that are still to be opened. They must not be
    /// forgotten when the first one is written down.
    waiting: Vec<WindowState>,
    /// Bex starts again. What is written down now is what comes back, whichever window closes first.
    restarts: bool,
}

impl Global for Session {}

/// Starts to remember the windows. Without this, in tests for example, nothing is kept.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(Session::default());
    cx.on_window_closed(|cx, id| {
        if !cx.has_global::<Session>() || cx.global::<Session>().restarts {
            return;
        }
        let session = cx.global_mut::<Session>();
        // The last one stays: it is the one that comes back.
        if session.windows.len() > 1
            && let Some(at) = session
                .windows
                .iter()
                .position(|(window, ..)| *window == id)
        {
            let (.., closed) = session.windows.remove(at);
            // The tabs of the others can be opened again, one after the other in the order they had.
            AppState::update(cx, |state| {
                for tab in closed.tabs.into_iter().rev() {
                    state.tab_closed(tab);
                }
            });
            write_down(cx);
        }
    })
    .detach();
}

/// Follows a new window. Called while it is made.
pub(crate) fn follow(
    this: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Vec<Subscription> {
    if !cx.has_global::<Session>() {
        return Vec::new();
    }
    let handle = window.window_handle();
    cx.global_mut::<Session>()
        .windows
        .push((handle.window_id(), handle, WindowState::default()));
    vec![
        cx.subscribe(this, |workbench, _, event, cx| match event {
            WorkbenchEvent::ActiveTabChanged
            | WorkbenchEvent::ActiveTabUpdated(TabEvent::Location) => {
                visited(workbench, cx);
                changed(cx);
            }
            WorkbenchEvent::TabsChanged => changed(cx),
            WorkbenchEvent::ActiveTabUpdated(_) => {}
        }),
        cx.observe_window_bounds(window, |_, _, cx| changed(cx)),
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                let id = window.window_handle().window_id();
                let windows = &mut cx.global_mut::<Session>().windows;
                if let Some(at) = windows.iter().position(|(window, ..)| *window == id) {
                    let front = windows.remove(at);
                    windows.push(front);
                }
                changed(cx);
            }
        }),
    ]
}

/// Puts the place of the current tab at the top of the recent ones.
fn visited(workbench: &Workbench, cx: &mut App) {
    let Some(tab) = workbench.active_tab() else {
        return;
    };
    let Some(location) = tab.location(cx) else {
        return;
    };
    // Home and This PC are one click away already. A terminal goes through folders that nobody looks at.
    let is_page = matches!(location, Location::Home | Location::ThisPc);
    let shows_places = TabRequest::for_location(&location, cx)
        .is_some_and(|request| request.kind.as_ref() == tab.kind(cx));
    if !is_page && shows_places {
        AppState::update(cx, |state| state.visited(&location));
    }
}

/// Something about a window is different. Writes all of them down in a moment.
fn changed(cx: &mut App) {
    let session = cx.global::<Session>();
    if session.saving.is_some() || session.restarts {
        return;
    }
    let saving = cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(SETTLE).await;
        cx.update(|cx| {
            cx.global_mut::<Session>().saving = None;
            take_all(cx);
            write_down(cx);
        });
    });
    cx.global_mut::<Session>().saving = Some(saving);
}

/// Reads every window as it is now.
fn take_all(cx: &mut App) {
    let windows: Vec<_> = cx
        .global::<Session>()
        .windows
        .iter()
        .map(|(id, handle, _)| (*id, *handle))
        .collect();
    for (id, handle) in windows {
        let state = handle.update(cx, |_, window, cx| take(window, cx));
        if let Ok(Some(state)) = state {
            set(id, state, cx);
        }
    }
}

/// Writes everything down as it is, for the Bex that comes next. With `false` this one goes on after all.
pub(crate) fn restarts(restarts: bool, cx: &mut App) {
    if !cx.has_global::<Session>() {
        return;
    }
    if restarts {
        take_all(cx);
        write_down(cx);
    }
    let session = cx.global_mut::<Session>();
    session.saving = None;
    session.restarts = restarts;
}

fn take(window: &Window, cx: &App) -> Option<WindowState> {
    let workbench = Workbench::of(window, cx)?;
    let request = workbench.read(cx).session(window, cx);
    // While it is being filled or taken apart it has none.
    (!request.tabs.is_empty()).then(|| to_state(&request))
}

fn set(id: WindowId, state: WindowState, cx: &mut App) {
    let windows = &mut cx.global_mut::<Session>().windows;
    if let Some((.., kept)) = windows.iter_mut().find(|(window, ..)| *window == id) {
        *kept = state;
    }
}

fn write_down(cx: &mut App) {
    let session = cx.global::<Session>();
    let open = session.windows.iter().map(|(.., state)| state);
    let windows: Vec<_> = session
        .waiting
        .iter()
        .chain(open)
        .filter(|state| !state.tabs.is_empty())
        .cloned()
        .collect();
    if !windows.is_empty() {
        AppState::update(cx, |state| state.windows = windows);
    }
}

/// A window is about to close. This is the last chance to see its tabs.
pub(crate) fn closing(window: &Window, cx: &mut App) {
    if !cx.has_global::<Session>() {
        return;
    }
    if let Some(state) = take(window, cx) {
        set(window.window_handle().window_id(), state, cx);
        write_down(cx);
    }
}

fn to_state(request: &WindowRequest) -> WindowState {
    let bounds = request
        .bounds
        .map(|bounds| bounds.get_bounds())
        .unwrap_or_default();
    WindowState {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
        maximized: matches!(request.bounds, Some(WindowBounds::Maximized(_))),
        tabs: request.tabs.iter().map(tab_state).collect(),
        active: request.active,
    }
}

pub(crate) fn tab_state(tab: &TabRequest) -> TabState {
    TabState {
        kind: tab.kind.to_string(),
        location: tab.location.clone().map(Place),
        data: tab.state.clone().unwrap_or_default(),
    }
}

pub(crate) fn tab_request(tab: &TabState) -> TabRequest {
    TabRequest {
        kind: tab.kind.clone().into(),
        location: tab.location.clone().map(|place| place.0),
        select: None,
        state: None,
    }
    .state(tab.data.clone())
}

/// The window again, or in the middle of the main screen when its own screen is gone.
fn to_request(state: &WindowState, with_tabs: bool, screens: &[Bounds<Pixels>]) -> WindowRequest {
    let bounds = Bounds {
        origin: point(px(state.x), px(state.y)),
        size: size(px(state.width), px(state.height)),
    };
    let fits = [state.x, state.y, state.width, state.height]
        .iter()
        .all(|n| n.is_finite())
        && state.width >= 100.
        && state.height >= 100.
        && is_within_reach(bounds, screens);
    WindowRequest {
        tabs: if with_tabs {
            state.tabs.iter().map(tab_request).collect()
        } else {
            Vec::new()
        },
        active: if with_tabs { state.active } else { 0 },
        bounds: fits.then_some(if state.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }),
    }
}

/// Whether enough of the title bar is on a screen to move the window with.
fn is_within_reach(window: Bounds<Pixels>, screens: &[Bounds<Pixels>]) -> bool {
    let title_bar = Bounds {
        origin: window.origin,
        size: size(window.size.width, px(GRIP.1)),
    };
    screens.iter().any(|screen| {
        let seen = screen.intersect(&title_bar);
        seen.size.width >= px(GRIP.0) && seen.size.height >= px(GRIP.1 / 2.)
    })
}

/// The screen that a window is on: the one with the middle of it, or the first that has some of it. GPUI moves a window
/// to the main screen when it isn't told.
pub(crate) fn display_for(bounds: &WindowBounds, cx: &App) -> Option<DisplayId> {
    let bounds = bounds.get_bounds();
    let displays = cx.displays();
    let with_middle = displays
        .iter()
        .find(|display| display.bounds().contains(&bounds.center()));
    with_middle
        .or_else(|| {
            displays
                .iter()
                .find(|display| display.bounds().intersects(&bounds))
        })
        .map(|display| display.id())
}

/// What a start of `bex.exe` asks for. A second start sends it to the Bex that runs already.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchRequest {
    /// Files and folders to open, as they were typed.
    pub open: Vec<String>,
    /// The folder that relative ones start from.
    pub folder: Option<String>,
    /// Windows says that this is a folder: its whole path, and nothing in it stands for something else.
    pub exact: bool,
    /// A tab for the folder was opened a moment ago, and the file is to be selected there.
    pub select: bool,
    /// Bex takes over from itself, after an update: the tabs come back whatever Settings say. Never sent to another Bex.
    #[serde(skip)]
    pub restarted: bool,
}

impl LaunchRequest {
    /// Reads the arguments after the name of the program. Those that start with `--` are not places.
    pub fn new(arguments: impl IntoIterator<Item = OsString>, folder: Option<&Path>) -> Self {
        let mut arguments = arguments.into_iter().peekable();
        let exact = arguments.next_if(|first| first == FROM_WINDOWS).is_some();
        let places = arguments.filter_map(|argument| {
            let text = argument.to_string_lossy();
            // Windows turns `"C:\"` into `C:"`, because `\"` is a quote that was meant.
            let text = text.trim_end_matches('"');
            let text = if exact { text } else { text.trim() };
            (!text.is_empty() && (exact || !text.starts_with("--"))).then(|| text.to_owned())
        });
        Self {
            open: places.collect(),
            folder: folder.map(|folder| folder.to_string_lossy().into_owned()),
            exact,
            select: false,
            restarted: false,
        }
    }

    /// Selects a file in the tab in front, if that shows the folder of the file.
    pub fn select(file: &Path) -> Self {
        Self {
            open: vec![file.to_string_lossy().into_owned()],
            folder: None,
            exact: true,
            select: true,
            restarted: false,
        }
    }

    /// For sending it to another process.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Reads what another process sent. `None` if it makes no sense.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

/// Opens the windows of last time, with the places that Bex was started for in a tab in front. Call it once, after every
/// crate's `init`.
///
/// The task gives the first window as soon as it exists; other windows follow. Without a place to open it is as quick as
/// [`open_window`], and no place is looked at before there is a window.
pub fn open_session(
    launch: LaunchRequest,
    cx: &mut App,
) -> Task<anyhow::Result<gpui::WindowHandle<Workbench>>> {
    let state = AppState::get(cx);
    let with_tabs = launch.restarted || AppSettings::get(cx).reopen_tabs;
    let screens: Vec<_> = cx
        .displays()
        .iter()
        .map(|display| display.visible_bounds())
        .collect();
    let mut windows: Vec<_> = state.windows.iter().collect();
    let mut first = windows
        .pop()
        .map(|front| to_request(front, with_tabs, &screens))
        .unwrap_or_default();
    let others: Vec<_> = if with_tabs {
        windows.into_iter().cloned().collect()
    } else {
        Vec::new()
    };
    if cx.has_global::<Session>() {
        cx.global_mut::<Session>().waiting = others.clone();
    }
    if launch.open.is_empty() {
        let opening = open_window(first, cx);
        open_others(others, screens, cx);
        return opening;
    }
    let looking = find_places(launch, LAUNCH_PATIENCE, cx);
    cx.spawn(async move |cx| {
        let tabs = looking.await;
        let opening = cx.update(|cx| {
            first.active = first.tabs.len() + tabs.len().saturating_sub(1);
            first.tabs.extend(tabs);
            let opening = open_window(first, cx);
            open_others(others, screens, cx);
            opening
        });
        opening.await
    })
}

/// The windows behind the first one, after it has been drawn. They stay behind it, and it keeps the keyboard.
fn open_others(windows: Vec<WindowState>, screens: Vec<Bounds<Pixels>>, cx: &mut App) {
    if windows.is_empty() {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SETTLE).await;
        let front = cx.update(|cx| {
            let session = cx.global::<Session>();
            session.windows.last().map(|(_, window, _)| *window)
        });
        for (index, window) in windows.into_iter().enumerate() {
            let opening = cx.update(|cx| {
                let session = cx.global_mut::<Session>();
                session.waiting.retain(|other| *other != window);
                open(to_request(&window, true, &screens), false, cx)
            });
            let opened = match opening.await {
                Ok(opened) => AnyWindowHandle::from(opened),
                Err(error) => {
                    log::error!("could not open a window of last time: {error:#}");
                    continue;
                }
            };
            let owners = cx.update(|cx| {
                move_back(&mut cx.global_mut::<Session>().windows, opened, index);
                Some((owner(opened, cx), owner(front?, cx)))
            });
            // Windows shows a new window above all others, also when it doesn't get the keyboard.
            if let Some((opened, front)) = owners {
                bex_platform::place_behind(opened, front);
            }
        }
    })
    .detach();
}

/// A window that was opened behind the others is not the one that was used last.
fn move_back(
    windows: &mut [(WindowId, AnyWindowHandle, WindowState)],
    opened: AnyWindowHandle,
    to: usize,
) {
    if let Some(from) = windows.iter().position(|(_, window, _)| *window == opened)
        && to < from
    {
        windows[to..=from].rotate_right(1);
    }
}

/// For Windows' own dialogs. It has none while something of the window is being updated.
pub(crate) fn owner(window: AnyWindowHandle, cx: &mut App) -> Owner {
    window
        .update(cx, |_, window, _| crate::window::owner(window))
        .unwrap_or(Owner::NONE)
}

/// The window that was used last. While another program is in front, as when Bex is started from there, none is active.
fn last_in_front(cx: &App) -> Option<AnyWindowHandle> {
    let session = cx.try_global::<Session>();
    let last = session.and_then(|session| session.windows.last());
    last.map(|(_, window, _)| *window)
}

/// Opens what another start of `bex.exe` asks for, and brings it to the front: places in new tabs of the window that was
/// used last on this desktop, and a new window when there is none or no place was named. The task ends when it is there.
pub fn open_launched(launch: LaunchRequest, cx: &mut App) -> Task<()> {
    let select = launch.select;
    let looking = find_places(launch, LAUNCH_PATIENCE * 5, cx);
    cx.spawn(async move |cx| {
        let tabs = looking.await;
        if !tabs.is_empty() && cx.update(|cx| open_in_last_window(&tabs, select, cx)) {
            return;
        }
        let opening = cx.update(|cx| {
            let front = last_in_front(cx).and_then(|window| {
                window
                    .update(cx, |_, window, _| window.window_bounds())
                    .ok()
            });
            let bounds = front.and_then(|front| beside(front, cx));
            let active = tabs.len().saturating_sub(1);
            open_window(
                WindowRequest {
                    tabs,
                    active,
                    bounds,
                },
                cx,
            )
        });
        match opening.await {
            Ok(window) => {
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
            }
            Err(error) => log::error!("could not open a window: {error:#}"),
        }
    })
}

/// Says whether there is a window on the desktop that the person looks at. On another one nobody would see the tabs.
pub(crate) fn open_in_last_window(tabs: &[TabRequest], select: bool, cx: &mut App) -> bool {
    let windows = cx.try_global::<Session>().map(|session| &session.windows);
    let windows: Vec<_> = windows.into_iter().flatten().map(|it| it.1).collect();
    let is_here = |window: &AnyWindowHandle| !is_on_another_desktop(owner(*window, cx));
    let Some(window) = windows.into_iter().rev().find(is_here) else {
        return false;
    };
    let opened = window.update(cx, |_, window, cx| {
        let workbench = Workbench::of(window, cx)?;
        workbench.update(cx, |workbench, cx| {
            for tab in tabs {
                // Another program may have opened a folder in between.
                let active = workbench.active_index();
                let shows = |shown: &dyn TabHandle| matches!((shown.location(cx), &tab.location), (Some(a), Some(b)) if a.is_same(b));
                let there = (workbench.tabs().enumerate())
                    .filter(|(_, shown)| select && shows(*shown))
                    .min_by_key(|(index, _)| index.abs_diff(active));
                let there = there.map(|(index, _)| index);
                let open_in = if let Some(index) = there {
                    workbench.activate_tab(index, window, cx);
                    OpenIn::Here
                } else {
                    OpenIn::NewTab
                };
                workbench.open(tab.clone(), open_in, window, cx);
            }
        });
        window.activate_window();
        Some(())
    });
    matches!(opened, Ok(Some(())))
}

/// The workbench of the window that was used last.
pub(crate) fn last_workbench(cx: &mut App) -> Option<Entity<Workbench>> {
    let last = last_in_front(cx);
    last.and_then(|window| {
        window
            .update(cx, |_, window, cx| Workbench::of(window, cx))
            .ok()?
    })
    .or_else(|| Workbench::all(cx).pop())
}

/// Brings the window that was used last to the front, with the keyboard in it.
pub fn show_last_window(cx: &mut App) {
    if let Some(window) = last_in_front(cx) {
        window
            .update(cx, |_, window, _| window.activate_window())
            .ok();
    }
}

/// The tabs for the places on the command line. What comes from there is only ever opened as a place, never run.
fn find_places(launch: LaunchRequest, patience: Duration, cx: &mut App) -> Task<Vec<TabRequest>> {
    let base = launch
        .folder
        .as_deref()
        .and_then(|folder| Location::parse(folder).ok());
    let Some(addresses) = cx.try_global::<Addresses>().cloned() else {
        return Task::ready(Vec::new());
    };
    cx.spawn(async move |cx| {
        // All at once: several on servers that are off take no longer than one.
        let looking = launch.open.iter().map(|text| {
            let (addresses, base, mut cx) = (&addresses, base.as_ref(), cx.clone());
            async move {
                if launch.select {
                    return in_its_folder(text);
                }
                if launch.exact {
                    return addresses.find_exact(text, patience, &mut cx).await;
                }
                addresses.find_place(text, base, patience, &mut cx).await
            }
        });
        let places = futures::future::join_all(looking).await;
        let mut tabs = Vec::new();
        for (text, found) in launch.open.iter().zip(places) {
            let Some(Destination::Place { location, select }) = found else {
                log::warn!("there is no {text:?} to open");
                continue;
            };
            let request = cx.update(|cx| TabRequest::for_location(&location, cx));
            tabs.extend(request.map(|request| request.select(select)));
        }
        tabs
    })
}

/// An item in the folder that it is in, where a folder or an archive would otherwise be opened itself.
fn in_its_folder(path: &str) -> Option<Destination> {
    let item = Location::parse(path).ok()?;
    let location = item.parent()?;
    let select = item.file_name();
    Some(Destination::Place { location, select })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(1920.), px(1040.)),
        }
    }

    fn window(x: f32, y: f32) -> WindowState {
        WindowState {
            x,
            y,
            width: 1180.,
            height: 760.,
            maximized: false,
            tabs: vec![TabState {
                kind: "files".into(),
                location: Some(Place(Location::Home)),
                data: serde_json::json!({ "scroll": 3 }),
            }],
            active: 0,
        }
    }

    #[test]
    fn a_window_comes_back_where_it_was() {
        let screens = [screen(0., 0.), screen(1920., 0.)];
        let there = |state: &WindowState| to_request(state, true, &screens).bounds;
        for (x, y) in [(300., 200.), (2500., 100.), (-1000., 5.)] {
            let bounds = there(&window(x, y))
                .expect("it is within reach")
                .get_bounds();
            assert_eq!(bounds.origin, point(px(x), px(y)));
        }
        let mut maximized = window(300., 200.);
        maximized.maximized = true;
        assert!(matches!(
            there(&maximized),
            Some(WindowBounds::Maximized(_))
        ));
        // The second screen is unplugged, the taskbar moved, the file is damaged: the middle of the main screen.
        let one = [screen(0., 0.)];
        assert_eq!(to_request(&window(2500., 100.), true, &one).bounds, None);
        assert_eq!(there(&window(300., 1035.)), None);
        assert_eq!(there(&window(300., -500.)), None);
        assert_eq!(there(&window(f32::NAN, 0.)), None);
        assert_eq!(there(&WindowState::default()), None);
    }

    #[test]
    fn a_tab_comes_back_as_it_was() {
        let state = window(0., 0.);
        let request = to_request(&state, true, &[screen(0., 0.)]);
        assert_eq!(to_state(&request), state);
        assert!(to_request(&state, false, &[]).tabs.is_empty());
    }

    #[test]
    fn arguments_are_places() {
        let arguments = ["--gallery", "C:\"", " D:\\work ", "", "..\\x"].map(OsString::from);
        let launch = LaunchRequest::new(arguments, Some(Path::new("/tmp")));
        assert_eq!(launch.open, ["C:", "D:\\work", "..\\x"]);
        assert_eq!(launch.folder.as_deref(), Some("/tmp"));
        assert_eq!(LaunchRequest::from_bytes(&launch.to_bytes()), Some(launch));
        assert_eq!(LaunchRequest::from_bytes(b"rubbish"), None);
        assert_eq!(
            LaunchRequest::from_bytes(b"{}"),
            Some(LaunchRequest::default())
        );
        // As Windows starts Bex for a drive that another program opens.
        let launch = LaunchRequest::new(["--from-windows", "C:\""].map(OsString::from), None);
        assert_eq!(launch.open, ["C:"]);
        // Whatever a folder is called, it is no option and no variable, and the space belongs to it.
        for name in [r"C:\%TEMP%", r"C:\a ", "--gallery"] {
            let launch = LaunchRequest::new(["--from-windows", name].map(OsString::from), None);
            assert!(launch.exact && launch.open == [name], "{name}");
        }
        let select = LaunchRequest::select(Path::new("/tmp/a b.txt"));
        assert!(select.select && select.open == ["/tmp/a b.txt"]);
        let Some(Destination::Place { location, select }) = in_its_folder(r"C:\Windows") else {
            panic!("a folder is in its drive");
        };
        assert!(location.is_same(&Location::parse(r"C:\").expect("a drive")));
        assert_eq!(select, Some(bex_core::NameRef::new("Windows").to_name()));
    }
}
