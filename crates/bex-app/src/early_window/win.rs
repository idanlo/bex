//! The window itself, in plain Win32: nothing here is newer than Windows 10, and the rounded corners of Windows 11 are
//! only asked for.

use std::{
    cell::Cell,
    ffi::c_void,
    sync::atomic::{AtomicIsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

use bex_platform::{Owner, process};
use bex_settings::{DataFolder, perf};
use bex_ui::{ThemeChoice, ThemeMode};
use bex_workbench::Workbench;
use gpui::{App, Bounds, DevicePixels, Hsla, point, size};
use parking_lot::{Condvar, Mutex};
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_CLOAK, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TRANSITIONS_FORCEDISABLED,
                DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_VISIBLE_FRAME_BORDER_THICKNESS,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWINDOWATTRIBUTE, DwmFlush,
                DwmGetWindowAttribute, DwmSetWindowAttribute,
            },
            Gdi::{
                AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
                CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
                EnumDisplayMonitors, GdiAlphaBlend, GdiFlush, GetDC, GetMonitorInfoW, HDC,
                HMONITOR, MONITORINFO, ReleaseDC, SelectObject,
            },
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            Threading::{GetCurrentProcessId, GetStartupInfoW, STARTF_USESHOWWINDOW, STARTUPINFOW},
        },
        UI::{
            Accessibility::{
                HCF_HIGHCONTRASTON, HIGHCONTRASTW, HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent,
            },
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Error, Result, w},
};

use super::{Look, Plan, Screen, plan, saved, surfaces};

/// It never stands there longer than this. Going earlier would hurt the slowest starts: the window would come, go, and
/// come once more. Starts of five seconds were seen in the VMs, with nothing wrong but a busy graphics driver.
const AT_MOST: Duration = Duration::from_secs(10);

/// How long the message box waits for it to be gone.
const PATIENCE: Duration = Duration::from_secs(1);

/// To the window: Windows is done with showing the real one, and it is where it belongs.
const SHOWN: u32 = WM_APP;
/// To the window: there will be no real one.
const NEVER: u32 = WM_APP + 1;

/// How far it is. It is locked for a single call to Windows at most, also by the main thread.
static STAGE: Mutex<Stage> = Mutex::new(Stage::None);
static OVER: Condvar = Condvar::new();
/// The real window, as soon as it is made. From then on it is cloaked, until [`change_over`]. It changes under the lock of
/// [`STAGE`].
static REAL: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// Nobody has asked for one, or it is gone, or it came too late.
    None,
    /// It is being made. Nobody has seen it.
    Coming,
    /// It is on the screen.
    Here(isize),
}

/// Shows the window, from a thread of its own. Returns at once.
///
/// Only for a start that opens a window in this process.
/// `for_a_place`: Bex is started with something to open.
pub fn open(folder: &DataFolder, for_a_place: bool) {
    // Asked for by whoever measures what it brings.
    if std::env::var_os("BEX_NO_EARLY_WINDOW").is_some_and(|value| value == "1") {
        return;
    }
    *STAGE.lock() = Stage::Coming;
    let folder = folder.clone();
    let work = move || {
        let begun = Instant::now();
        match stand_in(&folder, for_a_place) {
            // The log has its file by now, unless the window never came.
            Ok(Some(story)) => log::info!("{story}"),
            Ok(None) => log::debug!("no early window: {:?}", begun.elapsed()),
            Err(error) => log::warn!("no early window: {error}"),
        }
        over();
    };
    let thread = std::thread::Builder::new().name("bex-early".into());
    if let Err(error) = thread.spawn(work) {
        log::warn!("no early window: {error}");
        over();
    }
}

/// Has the first real window take its place.
pub fn follow(cx: &mut App) {
    cx.observe_new::<Workbench>(|_, window, _| {
        let Some(window) = window else { return };
        let real = crate::front::owner(window);
        let early = {
            let mut stage = STAGE.lock();
            match *stage {
                Stage::None => return,
                // The real one is as quick. One after the other would only flicker.
                Stage::Coming => {
                    *stage = Stage::None;
                    return;
                }
                Stage::Here(_) if real == Owner::NONE || REAL.load(Relaxed) != 0 => return,
                Stage::Here(early) => {
                    // From here on it is uncloaked by whatever comes first: the early window, or its end.
                    REAL.store(real.0, Relaxed);
                    cloak(hwnd(real.0), true);
                    early
                }
            }
        };
        // The window is on the screen already, as far as anybody can see. It must not open once more.
        set_transitions(hwnd(real.0), false);
        window.on_next_frame(move |_, cx| {
            // GPUI draws and shows the window right after this, and only then are other tasks run.
            cx.spawn(async move |cx| {
                settle(real, early);
                // SAFETY: only numbers are sent. A window that is gone is an error.
                let told = unsafe { PostMessageW(Some(hwnd(early)), SHOWN, WPARAM(0), LPARAM(0)) };
                if told.is_ok() {
                    // The other thread needs a few milliseconds. If it ever hung, Bex would run and nobody would see it.
                    cx.background_executor().timer(PATIENCE).await;
                }
                cloak(hwnd(real.0), false);
                set_transitions(hwnd(real.0), true);
            })
            .detach();
        });
    })
    .detach();
}

/// Where the real window belongs, now that Windows has shown it.
///
/// Windows lets a new window come to the front only if the person has done nothing since the start. After a key or a
/// click it opens behind the program they came from, and Bex would seem to vanish. For the main thread, outside of any
/// update.
fn settle(real: Owner, early: isize) {
    // SAFETY: questions and requests about windows by their handles. One that is gone is an error.
    unsafe {
        let front = GetForegroundWindow();
        if front == hwnd(early) {
            // They have clicked on it.
            let _ = SetForegroundWindow(hwnd(real.0));
        } else if front != hwnd(real.0) && IsWindow(Some(hwnd(early))).as_bool() {
            // Whatever they are doing keeps the keyboard, and stays above Bex if it was.
            bex_platform::place_behind(real, Owner(early));
        }
    }
}

/// No window comes. Blocks until this one is gone, a second at most.
pub fn close() {
    let mut stage = STAGE.lock();
    match *stage {
        Stage::None => {}
        Stage::Coming => *stage = Stage::None,
        Stage::Here(early) => {
            // SAFETY: only numbers are sent. A window that is gone is an error.
            let told = unsafe { PostMessageW(Some(hwnd(early)), NEVER, WPARAM(0), LPARAM(0)) };
            let until = Instant::now() + PATIENCE;
            while told.is_ok() && *stage != Stage::None {
                if OVER.wait_until(&mut stage, until).timed_out() {
                    return;
                }
            }
        }
    }
}

/// It is gone, or never came. The real window can't be left cloaked by a start that went another way.
fn over() {
    let real = {
        let mut stage = STAGE.lock();
        *stage = Stage::None;
        REAL.load(Relaxed)
    };
    if real != 0 {
        cloak(hwnd(real), false);
    }
    OVER.notify_all();
}

fn hwnd(window: isize) -> HWND {
    HWND(window as *mut c_void)
}

/// The whole life of the window. `None`: it was not wanted here, or the real one was as quick.
fn stand_in(folder: &DataFolder, for_a_place: bool) -> Result<Option<String>> {
    if !opens_as_usual() || has_contrast_theme() || !process::has_desktop() {
        return Ok(None);
    }
    let Some((settings, state)) = saved(folder) else {
        return Ok(None);
    };
    let Some(plan) = plan(&settings, &state, &screens(), for_a_place) else {
        return Ok(None);
    };
    let look = Look {
        mode: match plan.theme {
            ThemeChoice::Light => ThemeMode::Light,
            ThemeChoice::Dark => ThemeMode::Dark,
            ThemeChoice::System if apps_are_dark() => ThemeMode::Dark,
            ThemeChoice::System => ThemeMode::Light,
        },
        mica: !plan.solid && bex_platform::Services::new().system.no_mica().is_none(),
    };
    let window = Early::new(&plan, look)?;
    EARLY.set(window.0);
    let _shown = Shown::listen();
    window.paint(&plan, look)?;
    {
        let mut stage = STAGE.lock();
        if *stage != Stage::Coming {
            return Ok(None);
        }
        window.set(DWMWA_CLOAK, false)?;
        *stage = Stage::Here(window.0.0 as isize);
    }
    perf::mark("early window");
    let since = process::age();
    let real = window.wait();
    let same = real.is_none_or(|real| window.stands_like(real));
    let until = process::age();
    drop(window);
    let ms = |age: Option<Duration>| age.unwrap_or_default().as_secs_f64() * 1000.;
    let end = match real {
        None => "no window came",
        Some(_) if same => "the window has taken its place",
        Some(_) => "the window stands somewhere else",
    };
    let (since, until) = (ms(since), ms(until));
    Ok(Some(format!(
        "an early window stood there from {since:.1} to {until:.1} ms: {end}"
    )))
}

/// Whether the window opens neither minimized nor maximized by the link that Bex was started with. Windows applies that
/// to the first `ShowWindow` of a process, so the early window is shown in another way.
fn opens_as_usual() -> bool {
    let mut start = STARTUPINFOW::default();
    // SAFETY: fills in a structure of ours.
    unsafe { GetStartupInfoW(&mut start) };
    let show = SHOW_WINDOW_CMD(start.wShowWindow.into());
    !start.dwFlags.contains(STARTF_USESHOWWINDOW)
        || [SW_SHOWNORMAL, SW_SHOW, SW_SHOWDEFAULT].contains(&show)
}

fn has_contrast_theme() -> bool {
    let mut state = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure belongs to this question and knows its size.
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            state.cbSize,
            Some((&raw mut state).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    asked.is_ok() && state.dwFlags.contains(HCF_HIGHCONTRASTON)
}

/// The switch in Settings, Personalization, Colors, as it is saved. GPUI asks WinRT, which is slow the first time.
fn apps_are_dark() -> bool {
    let (mut light, mut size) = (1u32, size_of::<u32>() as u32);
    // SAFETY: both names end with a zero, and Windows writes at most `size` bytes.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
    };
    read == ERROR_SUCCESS && light == 0
}

/// In the order in which GPUI sees them.
fn screens() -> Vec<Screen> {
    unsafe extern "system" fn found(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        screens: LPARAM,
    ) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut same) = (0, 0);
        // SAFETY: Windows calls this from within `EnumDisplayMonitors`, with the pointer it was given. The rest are
        // structures of ours.
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool()
                && GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same).is_ok()
            {
                (*(screens.0 as *mut Vec<Screen>)).push(Screen {
                    physical: bounds(info.rcMonitor),
                    work: bounds(info.rcWork),
                    scale: dpi as f32 / USER_DEFAULT_SCREEN_DPI as f32,
                    is_main: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                });
            }
        }
        true.into()
    }
    let mut screens = Vec::new();
    // SAFETY: the list outlives the call.
    let asked =
        unsafe { EnumDisplayMonitors(None, None, Some(found), LPARAM(&raw mut screens as isize)) };
    if !asked.as_bool() {
        screens.clear();
    }
    screens
}

fn bounds(rect: RECT) -> Bounds<DevicePixels> {
    Bounds::from_corners(
        point(DevicePixels(rect.left), DevicePixels(rect.top)),
        point(DevicePixels(rect.right), DevicePixels(rect.bottom)),
    )
}

fn set<T>(window: HWND, attribute: DWMWINDOWATTRIBUTE, value: T) -> Result<()> {
    // SAFETY: Windows reads one value of the size it is told, during the call.
    unsafe {
        DwmSetWindowAttribute(
            window,
            attribute,
            (&raw const value).cast(),
            size_of::<T>() as u32,
        )
    }
}

fn get<T: Default>(window: HWND, attribute: DWMWINDOWATTRIBUTE) -> Result<T> {
    let mut value = T::default();
    // SAFETY: Windows writes one value of the size it is told.
    unsafe {
        DwmGetWindowAttribute(
            window,
            attribute,
            (&raw mut value).cast(),
            size_of::<T>() as u32,
        )
    }
    .map(|()| value)
}

/// Whether Windows moves and fades this window when it opens, closes, and is minimized.
fn set_transitions(window: HWND, on: bool) {
    if let Err(error) = set(window, DWMWA_TRANSITIONS_FORCEDISABLED, BOOL::from(!on)) {
        log::debug!("the window opens as Windows likes: {error}");
    }
}

/// Whether Windows leaves a window out of the picture. Everything else about it stays as if it were shown.
fn cloak(window: HWND, on: bool) {
    if let Err(error) = set(window, DWMWA_CLOAK, BOOL::from(on)) {
        log::debug!("could not cloak a window: {error}");
    }
}

/// The one goes and the other comes in the same picture of the screen: both at once would have two shadows, one on the
/// other. For the thread of the early window. A second call changes nothing.
fn change_over(early: HWND) {
    if CHANGED.replace(true) {
        return;
    }
    // SAFETY: nothing is handed over. It returns right after a picture, so both calls come long before the next.
    let _ = unsafe { DwmFlush() };
    cloak(hwnd(REAL.load(Relaxed)), false);
    cloak(early, true);
}

/// Whether one window is somewhere above the other.
fn is_above(window: HWND, other: HWND) -> bool {
    // SAFETY: questions about windows by their handles. One that is gone is an error, and ends it.
    let above = |window| unsafe { GetWindow(window, GW_HWNDPREV) }.ok();
    // Windows may change the order meanwhile, so the walk could be sent in circles.
    std::iter::successors(above(other), |next| above(*next))
        .take(1000)
        .any(|next| next == window)
}

thread_local! {
    /// What is left of the frame above the client area.
    static TOP: Cell<i32> = const { Cell::new(0) };
    static EARLY: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CHANGED: Cell<bool> = const { Cell::new(false) };
}

/// Has Windows tell this thread when the real window comes to the screen.
///
/// The main thread is still in `ShowWindow` then, with everything that Windows and other programs do in there: a second
/// and more after the PC was turned on. Only after that can it say so itself.
struct Shown(HWINEVENTHOOK);

impl Shown {
    fn listen() -> Self {
        // SAFETY: only windows of this process, and the procedure stays. It is called while this thread waits for
        // messages.
        Self(unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(shown),
                GetCurrentProcessId(),
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        })
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: made by this thread, and not yet given back.
            let _ = unsafe { UnhookWinEvent(self.0) };
        }
    }
}

unsafe extern "system" fn shown(
    _: HWINEVENTHOOK,
    _: u32,
    window: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // Below the early one it is also below the program in front: see `settle`.
    if object == OBJID_WINDOW.0
        && window.0 as isize == REAL.load(Relaxed)
        && is_above(window, EARLY.get())
    {
        change_over(EARLY.get());
    }
}

/// Destroyed when dropped, on the thread that made it.
struct Early(HWND);

impl Drop for Early {
    fn drop(&mut self) {
        // SAFETY: this thread made it.
        if let Err(error) = unsafe { DestroyWindow(self.0) } {
            log::warn!("the early window stays: {error}");
        }
    }
}

impl Early {
    /// Makes the window with everything but its colours. Nobody sees it yet: it is cloaked.
    fn new(plan: &Plan, look: Look) -> Result<Self> {
        /// What GPUI gives the real one.
        const STYLE: WINDOW_STYLE = WINDOW_STYLE(
            WS_SYSMENU.0
                | WS_THICKFRAME.0
                | WS_MAXIMIZEBOX.0
                | WS_MINIMIZEBOX.0
                | WS_CAPTION.0
                | WS_CLIPSIBLINGS.0,
        );
        // `WS_EX_TOOLWINDOW` keeps it off the taskbar and out of Alt+Tab.
        const EX_STYLE: WINDOW_EX_STYLE =
            WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_WINDOWEDGE.0);
        let mut border = RECT::default();
        let dpi = (plan.scale * USER_DEFAULT_SCREEN_DPI as f32).round() as u32;
        // SAFETY: a structure of ours.
        unsafe { AdjustWindowRectExForDpi(&mut border, STYLE, false, EX_STYLE, dpi)? };
        // The frame that can be seen is thinner than the one that Windows counts.
        let place = |visible: i32| {
            let (from, to) = (plan.frame.origin, plan.frame.bottom_right());
            RECT {
                left: from.x.0 + border.left + visible,
                top: from.y.0,
                right: to.x.0 + border.right - visible,
                bottom: to.y.0 + border.bottom - visible,
            }
        };
        let style = if plan.maximized.is_some() {
            STYLE | WS_MAXIMIZE
        } else {
            STYLE
        };
        let at = place(1);
        let class = w!("Bex::EarlyWindow");
        // SAFETY: the class and the window belong to this thread, and the procedure stays.
        let window = unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let registered = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            if registered == 0 {
                return Err(Error::from_thread());
            }
            Self(CreateWindowExW(
                EX_STYLE,
                class,
                w!("Bex"),
                style,
                at.left,
                at.top,
                at.right - at.left,
                at.bottom - at.top,
                None,
                None,
                Some(instance),
                None,
            )?)
        };
        window.set(DWMWA_CLOAK, true)?;
        window.set(DWMWA_TRANSITIONS_FORCEDISABLED, true)?;
        window
            .set(DWMWA_USE_IMMERSIVE_DARK_MODE, look.mode == ThemeMode::Dark)
            .ok(); // before Windows 10 2004 the frame stays light
        // Windows 11 gives a tool window smaller corners. Windows 10 knows neither this nor the next.
        set(window.0, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND).ok();
        let visible = get::<u32>(window.0, DWMWA_VISIBLE_FRAME_BORDER_THICKNESS).ok();
        TOP.set(visible.unwrap_or(0) as i32);
        let at = match plan.maximized {
            None => place(visible.unwrap_or(1) as i32),
            // Windows maximizes a tool window over the taskbar too.
            Some(work) => RECT {
                left: work.left().0 + border.left,
                top: work.top().0 + border.left,
                right: work.right().0 + border.right,
                bottom: work.bottom().0 + border.bottom,
            },
        };
        // SAFETY: a window of this thread. This one call shows it, and not `ShowWindow`: the first of those in a process
        // belongs to the real one.
        unsafe {
            SetWindowPos(
                window.0,
                None,
                at.left,
                at.top,
                at.right - at.left,
                at.bottom - at.top,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            )?;
            // The real one opens in front. Without this the frame would have the colours of one that isn't.
            SendMessageW(window.0, WM_NCACTIVATE, Some(WPARAM(1)), Some(LPARAM(0)));
        }
        Ok(window)
    }

    fn set(&self, attribute: DWMWINDOWATTRIBUTE, on: bool) -> Result<()> {
        set(self.0, attribute, BOOL::from(on))
    }

    fn paint(&self, plan: &Plan, look: Look) -> Result<()> {
        let mut client = RECT::default();
        // SAFETY: a structure of ours.
        unsafe { GetClientRect(self.0, &mut client)? };
        let size = size(DevicePixels(client.right), DevicePixels(client.bottom));
        // SAFETY: a window of this thread. What is made here is given back below, whatever happens in between.
        unsafe {
            let target = GetDC(Some(self.0));
            let source = CreateCompatibleDC(Some(target));
            let done = fill(target, source, &surfaces(plan, size, look));
            // What is painted has to have arrived before anybody sees the window.
            let _ = GdiFlush();
            let _ = DeleteDC(source);
            ReleaseDC(Some(self.0), target);
            done
        }
    }

    /// Serves the window until it isn't needed any more. Gives the real one, if one came.
    fn wait(&self) -> Option<HWND> {
        // SAFETY: messages of this thread, whose only window this is.
        unsafe {
            SetTimer(Some(self.0), 1, AT_MOST.as_millis() as u32, None);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.hwnd == self.0 {
                    match message.message {
                        SHOWN => {
                            change_over(self.0);
                            return Some(hwnd(REAL.load(Relaxed)));
                        }
                        NEVER | WM_TIMER => return None,
                        _ => {}
                    }
                }
                DispatchMessageW(&message);
            }
        }
        None
    }

    /// Whether the two stand in the same place.
    fn stands_like(&self, real: HWND) -> bool {
        let frame = |window| get::<RECT>(window, DWMWA_EXTENDED_FRAME_BOUNDS).ok();
        frame(self.0) == frame(real)
    }
}

/// Paints the surfaces one over the other, alpha included, which `FillRect` can't do.
///
/// # Safety
/// Both have to be alive, and `source` must have nothing of anybody else's selected.
unsafe fn fill(target: HDC, source: HDC, surfaces: &[(Bounds<DevicePixels>, Hsla)]) -> Result<()> {
    let one_pixel = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 1,
            biHeight: 1,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let over = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
        ..Default::default()
    };
    let mut pixel: *mut c_void = std::ptr::null_mut();
    // SAFETY: the caller's. The bitmap has one pixel of four bytes and is alive while it is written and read.
    unsafe {
        let bitmap = CreateDIBSection(
            Some(source),
            &one_pixel,
            DIB_RGB_COLORS,
            &mut pixel,
            None,
            0,
        )?;
        let before = SelectObject(source, bitmap.into());
        let mut done = Ok(());
        for (at, color) in surfaces {
            let color = color.to_rgb();
            let part = |value: f32| (value * color.a * 255.).round() as u8;
            let bytes = [
                part(color.b),
                part(color.g),
                part(color.r),
                (color.a * 255.).round() as u8,
            ];
            let _ = GdiFlush();
            pixel.cast::<[u8; 4]>().write(bytes);
            let (x, y) = (at.origin.x.0, at.origin.y.0);
            let (width, height) = (at.size.width.0, at.size.height.0);
            if !GdiAlphaBlend(target, x, y, width, height, source, 0, 0, 1, 1, over).as_bool() {
                done = Err(Error::from_thread());
            }
        }
        SelectObject(source, before);
        let _ = DeleteObject(bitmap.into());
        done
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // The title bar belongs to the client area, as in the real window.
        WM_NCCALCSIZE => {
            let rect = lparam.0 as *mut RECT;
            // SAFETY: Windows gives a rectangle, or a structure that begins with one.
            unsafe {
                let whole = *rect;
                let result = DefWindowProcW(window, message, wparam, lparam);
                (*rect).top = whole.top
                    + if IsZoomed(window).as_bool() {
                        (*rect).left - whole.left
                    } else {
                        TOP.get()
                    };
                result
            }
        }
        // It can be neither moved nor sized, and a click on it doesn't go to what is below.
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        // A click says that the person wants Bex in front, and gives this process the right to come there. The real
        // window then gets the keyboard from this one: Windows would refuse it after a click that went nowhere.
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            let real = hwnd(REAL.load(Relaxed));
            // SAFETY: requests about windows by their handles.
            unsafe {
                let is_here = IsWindowVisible(real).as_bool();
                let _ = SetForegroundWindow(if is_here { real } else { window });
            }
            LRESULT(0)
        }
        // Its frame always looks like that of the window in front, also while it hands over the keyboard.
        // SAFETY: called by Windows with what it gave us.
        WM_NCACTIVATE => unsafe { DefWindowProcW(window, message, WPARAM(1), lparam) },
        WM_CLOSE | WM_SYSCOMMAND | WM_DPICHANGED => LRESULT(0),
        // SAFETY: called by Windows with what it gave us.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}
