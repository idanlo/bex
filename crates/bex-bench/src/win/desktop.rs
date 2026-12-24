//! Windows on the desktop: finding, placing and closing them by handle. Nothing here asks a program for its elements.

use std::{
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                BeginPaint, CreateFontW, CreateSolidBrush, DT_BOTTOM, DT_RIGHT, DT_SINGLELINE,
                DeleteObject, DrawTextW, EndPaint, FONT_CHARSET, FONT_CLIP_PRECISION,
                FONT_OUTPUT_PRECISION, FONT_QUALITY, FillRect, GetMonitorInfoW, InvalidateRect,
                MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, SelectObject,
                SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, VK_C, VK_CONTROL,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PCWSTR, w},
};

use super::{facts, input, screen::Area};
use crate::{Fail, stop};

/// A window. Handles are numbers: they can go to other threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window(pub isize);

impl Window {
    fn raw(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    pub fn process(self) -> u32 {
        let mut id = 0;
        // SAFETY: writes the number into `id`. A window that is gone gives 0.
        unsafe { GetWindowThreadProcessId(self.raw(), Some(&mut id)) };
        id
    }

    pub fn class(self) -> String {
        let mut text = [0u16; 128];
        // SAFETY: Windows is told the size of the buffer by its type.
        let length = unsafe { GetClassNameW(self.raw(), &mut text) };
        String::from_utf16_lossy(&text[..length.max(0) as usize])
    }

    pub fn title(self) -> String {
        let mut text = [0u16; 512];
        // SAFETY: as above.
        let length = unsafe { GetWindowTextW(self.raw(), &mut text) };
        String::from_utf16_lossy(&text[..length.max(0) as usize])
    }

    pub fn area(self) -> Area {
        let mut rect = RECT::default();
        // SAFETY: writes into `rect`, which stays empty if the window is gone.
        let _ = unsafe { GetWindowRect(self.raw(), &mut rect) };
        Area {
            x: rect.left,
            y: rect.top,
            w: rect.right - rect.left,
            h: rect.bottom - rect.top,
        }
    }

    pub fn exists(self) -> bool {
        // SAFETY: takes any number.
        unsafe { IsWindow(Some(self.raw())) }.as_bool()
    }

    /// Puts it at this place, not maximized and not minimized.
    pub fn place(self, at: Area) {
        // SAFETY: only numbers. If it fails the window stays where it was, and the caller compares.
        unsafe {
            if IsZoomed(self.raw()).as_bool() || IsIconic(self.raw()).as_bool() {
                let _ = ShowWindow(self.raw(), SW_RESTORE);
            }
            let _ = SetWindowPos(
                self.raw(),
                None,
                at.x,
                at.y,
                at.w,
                at.h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Where Windows would put it when it is neither maximized nor minimized, and whether it is.
    pub fn placement(self) -> Option<WINDOWPLACEMENT> {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: the size is set, as Windows asks.
        unsafe { GetWindowPlacement(self.raw(), &mut placement) }
            .ok()
            .map(|()| placement)
    }

    pub fn set_placement(self, placement: &WINDOWPLACEMENT) {
        // SAFETY: a placement that Windows gave.
        let _ = unsafe { SetWindowPlacement(self.raw(), placement) };
    }

    /// The window at a point of the screen, as a whole and not the part of it.
    pub fn at(x: i32, y: i32) -> Option<Self> {
        // SAFETY: only numbers. No window gives an empty handle, which has no ancestor either.
        let root = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
        (!root.is_invalid()).then_some(Self(root.0 as isize))
    }

    /// Whether it has the keyboard.
    pub fn is_front(self) -> bool {
        // SAFETY: takes nothing.
        unsafe { GetForegroundWindow() == self.raw() }
    }

    /// Whether this rectangle of the screen shows this window and no other, as far as its corners and its middle say.
    pub fn covers(self, area: Area) -> bool {
        owners(area).iter().all(|owner| *owner == Some(self))
    }

    /// Brings it to the front and gives it the keyboard.
    pub fn front(self) -> Result<(), Fail> {
        for attempt in 0..6 {
            // SAFETY: only handles.
            unsafe {
                if GetForegroundWindow() == self.raw() {
                    if attempt > 0 {
                        input::pause(150);
                    }
                    return Ok(());
                }
                // Windows lets a program choose the window in front only after input that it sent itself.
                input::nothing(attempt >= 3);
                let _ = SetForegroundWindow(self.raw());
            }
            input::pause(60);
        }
        Err(Fail::new("its window did not come to the front"))
    }

    /// Asks it to close, as the X button does.
    pub fn close(self) {
        // SAFETY: only a message.
        let _ = unsafe { PostMessageW(Some(self.raw()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    /// Closes it and waits until it is gone.
    pub fn close_and_wait(self, most: Duration) -> bool {
        self.close();
        let start = Instant::now();
        while self.exists() {
            if start.elapsed() > most {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// The first window inside this one with this class name that can be seen.
    pub fn child(self, class: &str) -> Option<Self> {
        let mut all = Vec::<Self>::new();
        // SAFETY: `add` gets the address of `all`, which outlives the call.
        unsafe {
            let _ = EnumChildWindows(Some(self.raw()), Some(add), LPARAM(&raw mut all as isize));
        }
        // SAFETY: only handles.
        all.into_iter().find(|child| {
            unsafe { IsWindowVisible(child.raw()) }.as_bool() && child.class() == class
        })
    }
}

/// # Safety
/// `list` must be the address of a `Vec<Window>`.
unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
    // SAFETY: both callers pass the address of their own list and wait for the end.
    let list = unsafe { &mut *(list.0 as *mut Vec<Window>) };
    list.push(Window(window.0 as isize));
    true.into()
}

/// Whose window is at the corners and in the middle of a rectangle.
pub fn owners(Area { x, y, w, h }: Area) -> [Option<Window>; 5] {
    [
        (x + 1, y + 1),
        (x + w - 2, y + 1),
        (x + 1, y + h - 2),
        (x + w - 2, y + h - 2),
        (x + w / 2, y + h / 2),
    ]
    .map(|(x, y)| Window::at(x, y))
}

/// The windows of File Explorer that a person has open, minimized ones too. Not those that Windows keeps hidden.
pub fn open_in_explorer() -> usize {
    let mut all = Vec::<Window>::new();
    // SAFETY: `add` gets the address of `all`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut all as isize)) };
    let is_open = |window: &&Window| {
        let mut cloaked = 0u32;
        // SAFETY: writes four bytes into `cloaked`; the rest are only handles.
        unsafe {
            let raw = window.raw();
            let _ = DwmGetWindowAttribute(raw, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            IsWindowVisible(raw).as_bool() && (cloaked == 0 || IsIconic(raw).as_bool())
        }
    };
    let explorers = all.iter().filter(is_open);
    explorers
        .filter(|window| window.class() == "CabinetWClass")
        .count()
}

/// The mark that this kit has opened windows of File Explorer since Explorer started. It is on the window of the desktop,
/// which belongs to the process that keeps memory of all of them, so the mark goes when the process does: with a
/// restart of the PC, and also when only Explorer was started anew. It is in memory only.
const MARK: PCWSTR = w!("BexBench has opened windows here");

pub fn leave_mark() {
    // SAFETY: only handles, and a number in the place of one. Without the mark the next run says less, and that is all.
    let _ = unsafe {
        SetPropW(
            GetShellWindow(),
            MARK,
            Some(HANDLE(std::ptr::dangling_mut())),
        )
    };
}

pub fn has_mark() -> bool {
    // SAFETY: only handles.
    !unsafe { GetPropW(GetShellWindow(), MARK) }.0.is_null()
}

/// The windows a person sees as windows: visible, not hidden by Windows, and not tiny.
pub fn all() -> Vec<Window> {
    let mut all = Vec::<Window>::new();
    // SAFETY: `add` gets the address of `all`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut all as isize)) };
    all.retain(|window| {
        let mut cloaked = 0u32;
        // SAFETY: writes four bytes into `cloaked`.
        let (visible, _) = unsafe {
            (
                IsWindowVisible(window.raw()).as_bool(),
                DwmGetWindowAttribute(window.raw(), DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4),
            )
        };
        let area = window.area();
        visible && cloaked == 0 && area.w > 200 && area.h > 120
    });
    all
}

/// The windows of File Explorer.
pub fn of_explorer() -> Vec<Window> {
    all()
        .into_iter()
        .filter(|window| window.class() == "CabinetWClass")
        .collect()
}

/// Waits for a window that `pick` accepts.
pub fn wait_for(most: Duration, pick: impl Fn(&Window) -> bool) -> Result<Option<Window>, Fail> {
    let start = Instant::now();
    loop {
        if let Some(window) = all().into_iter().find(|window| pick(window)) {
            return Ok(Some(window));
        }
        if start.elapsed() > most {
            return Ok(None);
        }
        stop::check()?;
        thread::sleep(Duration::from_millis(1));
    }
}

/// The part of the main screen that the taskbar leaves free.
pub fn work_area() -> Area {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the size is set, as Windows asks.
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(monitor, &mut info);
    }
    let r = info.rcWork;
    Area {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    }
}

/// How much larger than at 100% things are drawn on the main screen.
pub fn scale() -> f64 {
    let (mut x, mut y) = (0, 0);
    // SAFETY: writes two numbers. The scale of the session is only the second choice: it stays as it was at sign-in when
    // somebody changes the display's.
    let dpi = unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        match GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) {
            Ok(()) if x > 0 => x,
            _ => GetDpiForSystem(),
        }
    };
    f64::from(dpi) / 96.0
}

/// The colour of [`Sheet`], as in a picture of the screen.
pub const SHEET: u32 = 0x0060_6468;
static TEXT: Mutex<String> = Mutex::new(String::new());

/// A plain sheet over the desktop, behind the measured windows. What is on the person's screen then neither moves
/// inside the measured rectangle nor gets into a picture, and a new window is seen against one colour.
pub struct Sheet {
    window: Window,
    thread: Option<thread::JoinHandle<()>>,
}

impl Sheet {
    pub fn new() -> Result<Self, Fail> {
        let (tell, told) = mpsc::channel();
        let thread = thread::spawn(move || {
            // SAFETY: a window of our own class on this thread, whose messages are handled below until it closes.
            unsafe {
                let Ok(module) = GetModuleHandleW(None) else {
                    return;
                };
                let class = WNDCLASSW {
                    lpfnWndProc: Some(sheet),
                    hInstance: module.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("BexBenchSheet"),
                    ..Default::default()
                };
                RegisterClassW(&class);
                let area = work_area();
                let window = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    w!("BexBenchSheet"),
                    w!("Bex benchmark"),
                    WS_POPUP | WS_VISIBLE,
                    area.x,
                    area.y,
                    area.w,
                    area.h,
                    None,
                    None,
                    Some(module.into()),
                    None,
                );
                if let Ok(window) = &window {
                    listen_for_ctrl_c(*window);
                }
                let _ = tell.send(window.as_ref().map(|w| w.0 as isize).unwrap_or(0));
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    DispatchMessageW(&message);
                }
            }
        });
        match told.recv() {
            Ok(window) if window != 0 => Ok(Self {
                window: Window(window),
                thread: Some(thread),
            }),
            _ => Err(Fail::new("the sheet behind the windows could not be made")),
        }
    }

    pub fn window(&self) -> Window {
        self.window
    }

    /// Says something in its lower right corner. Only between measurements.
    pub fn say(&self, text: &str) {
        *TEXT.lock().unwrap_or_else(|e| e.into_inner()) = text.into();
        // SAFETY: only a handle.
        let _ = unsafe { InvalidateRect(Some(self.window.raw()), None, false) };
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        // SAFETY: only a message. The window belongs to the other thread, which ends with it.
        let _ = unsafe { PostMessageW(Some(self.window.raw()), WM_APP, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Ctrl+C, whichever window has the keyboard. The console alone is not enough: a person clicks it and presses the keys,
/// and if the kit has just brought the next measured window to the front, that one gets them and the run goes on.
fn listen_for_ctrl_c(window: HWND) {
    // SAFETY: only a handle of this thread and numbers. Windows forgets both when the window is destroyed.
    unsafe {
        let keys = MOD_CONTROL | MOD_NOREPEAT;
        let is_ours = !super::pretends("keys taken")
            && RegisterHotKey(Some(window), 1, keys, u32::from(VK_C.0)).is_ok();
        if !is_ours {
            // Another program has these keys. Then the kit looks at the keyboard itself.
            SetTimer(Some(window), 1, 20, None);
        }
    }
}

/// The window procedure of the sheet. It does nothing on Alt, F4 or a click, so that a stray key changes nothing.
unsafe extern "system" fn sheet(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Windows calls this with a window of our class and with arguments that fit the message.
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                let mut rect = RECT::default();
                let _ = GetClientRect(window, &mut rect);
                let (r, g, b) = (SHEET >> 16 & 0xff, SHEET >> 8 & 0xff, SHEET & 0xff);
                let brush = CreateSolidBrush(COLORREF(b << 16 | g << 8 | r));
                FillRect(dc, &rect, brush);
                let _ = DeleteObject(brush.into());
                let font = CreateFontW(
                    (-16.0 * scale()) as i32,
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    FONT_CHARSET(1),
                    FONT_OUTPUT_PRECISION(0),
                    FONT_CLIP_PRECISION(0),
                    FONT_QUALITY(5),
                    0,
                    w!("Segoe UI"),
                );
                let old = SelectObject(dc, font.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00ff_ffff));
                let mut text: Vec<u16> = TEXT
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .encode_utf16()
                    .collect();
                rect.right -= 16;
                rect.bottom -= 6;
                if !text.is_empty() {
                    DrawTextW(
                        dc,
                        &mut text,
                        &mut rect,
                        DT_RIGHT | DT_BOTTOM | DT_SINGLELINE,
                    );
                }
                SelectObject(dc, old);
                let _ = DeleteObject(font.into());
                let _ = EndPaint(window, &paint);
                LRESULT(0)
            }
            WM_HOTKEY => {
                facts::stop_now();
                LRESULT(0)
            }
            WM_TIMER => {
                let is_down = |key: u16| GetAsyncKeyState(i32::from(key)) < 0;
                if is_down(VK_CONTROL.0) && is_down(VK_C.0) {
                    facts::stop_now();
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CLOSE | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCOMMAND => LRESULT(0),
            WM_APP => {
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}
