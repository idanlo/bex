//! The native context menu (windows-shell.md, section 7).
//!
//! Building it loads code of every program that adds something to it. So it gets a thread of its own, `bex-menu`, for
//! as long as one menu lives. If some program hangs, that thread is left behind and the next menu has another one.

use std::{
    cell::RefCell,
    sync::{Arc, Once},
    time::{Duration, Instant},
};

use bex_core::{
    error::{Error, Result},
    worker::Worker,
};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW, GetModuleHandleW,
                GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
            },
            Threading::GetCurrentProcessId,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{Interface, PCSTR, PCWSTR, PSTR, PWSTR, w},
};

use super::{
    super::{error, text},
    apartment::{Apartment, Waker, on_own_thread, on_own_thread_with},
    items::{Group, folder},
};
use crate::{MenuChoice, MenuItem, MenuTarget, Reply, pool::Answer};

/// How long a menu may take to build before we give up on it.
const LIMIT: Duration = Duration::from_secs(3);

/// How long a menu that was prepared waits to be shown. Meanwhile the programs in it may keep the files open.
const KEEP: Duration = Duration::from_secs(30);

/// What Bex does itself. Everything else is carried out by whoever added it.
const OURS: [&str; 7] = [
    "cut",
    "copy",
    "paste",
    "delete",
    "rename",
    "link",
    "properties",
];

/// Commands that show a folder in Explorer, where Bex is meant to show it.
const OURS_FOR_FOLDERS: [&str; 2] = ["open", "explore"];

const FIRST_ID: u32 = 1;
const LAST_ID: u32 = 0x7FFF;

/// Starts menus, and keeps the one that was prepared.
pub struct Menus {
    prepared: Mutex<Option<Session>>,
    /// For the time limit.
    clock: Worker,
}

/// A menu that is being built, or waits to be shown, on its own thread.
struct Session {
    target: MenuTarget,
    order: Arc<Mutex<Order>>,
    waker: Waker,
}

/// What the thread of a menu is told, and tells.
#[derive(Default)]
struct Order {
    built: bool,
    /// Nobody needs the menu any more.
    over: bool,
    show: Option<Show>,
}

struct Show {
    at: POINT,
    /// The program that had the keyboard when the menu was asked for.
    front: u32,
    answer: Answer<MenuChoice>,
}

impl Menus {
    pub fn new() -> Self {
        Self {
            prepared: Mutex::default(),
            clock: Worker::new("bex-watchdog"),
        }
    }

    pub fn prepare(&self, target: MenuTarget) {
        let mut prepared = self.prepared.lock();
        if prepared
            .as_ref()
            .is_some_and(|old| old.target == target && !old.order.lock().over)
        {
            return;
        }
        if let Some(old) = prepared.replace(Session::start(target, false)) {
            old.end();
        }
    }

    pub fn show(
        &self,
        target: MenuTarget,
        x: i32,
        y: i32,
        extended: bool,
        reply: Reply<MenuChoice>,
    ) {
        let mut show = Some(Show {
            at: POINT { x, y },
            // SAFETY: a plain question.
            front: process_of(unsafe { GetForegroundWindow() }),
            answer: Answer::new(reply),
        });
        let prepared = self.prepared.lock().take();
        if let Some(session) = prepared {
            if !extended && session.target == target {
                session.show(&mut show, &self.clock);
            } else {
                session.end();
            }
        }
        if show.is_some() {
            Session::start(target, extended).show(&mut show, &self.clock);
        }
    }
}

impl Session {
    fn start(target: MenuTarget, extended: bool) -> Self {
        let session = Self {
            target: target.clone(),
            order: Arc::default(),
            waker: Waker::new(),
        };
        let order = session.order.clone();
        on_own_thread_with("bex-menu", session.waker.clone(), move |apartment| {
            serve(apartment, &target, extended, &order);
        });
        session
    }

    /// Asks the thread to show the menu, unless it has given up waiting for that.
    fn show(&self, show: &mut Option<Show>, clock: &Worker) {
        let mut order = self.order.lock();
        if order.over {
            return;
        }
        order.show = show.take();
        self.waker.wake();
        if order.built {
            return;
        }
        let order = self.order.clone();
        clock.post_after(LIMIT, move || {
            let mut order = order.lock();
            if order.built {
                return;
            }
            order.over = true;
            let show = order.show.take();
            drop(order);
            if let Some(show) = show {
                log::warn!("a context menu takes longer than {LIMIT:?}, giving up");
                show.answer.send(Err(Error::other(
                    "a program that adds to this menu does not respond",
                )));
            }
        });
    }

    fn end(self) {
        self.order.lock().over = true;
        self.waker.wake();
    }
}

/// The life of one menu, on its thread.
fn serve(apartment: &Apartment, target: &MenuTarget, extended: bool, order: &Mutex<Order>) {
    let start = Instant::now();
    let menu = NativeMenu::build(target, extended);
    log::debug!("built a context menu in {:.1?}", start.elapsed());
    order.lock().built = true;
    let start = Instant::now();
    let show = loop {
        {
            let mut order = order.lock();
            order.over |= start.elapsed() >= KEEP;
            if let Some(show) = order.show.take() {
                break show;
            }
            if order.over {
                return;
            }
        }
        apartment.sleep(Some(KEEP.saturating_sub(start.elapsed())));
    };
    show.answer
        .send(menu.and_then(|menu| menu.run(target, show.at, show.front)));
}

/// The entries of the native menu, with those of its submenus.
pub fn list(target: MenuTarget, extended: bool, reply: Reply<Vec<MenuItem>>) {
    let answer = Answer::new(reply);
    on_own_thread("bex-menu", move |_| {
        answer.send(NativeMenu::build(&target, extended).map(|menu| menu.items(menu.handle, 0)));
    });
}

/// A menu with the hidden window it belongs to. The window is ours and not Bex's, because a window and its owner share
/// their input: a program that hangs in this menu would freeze Bex.
struct NativeMenu {
    menu: IContextMenu,
    handle: HMENU,
    window: HWND,
}

impl Drop for NativeMenu {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|current| *current = None);
        // SAFETY: both are ours, and made on this thread.
        unsafe {
            let _ = DestroyMenu(self.handle);
            let _ = DestroyWindow(self.window);
        }
    }
}

thread_local! {
    /// The menu whose submenus the window of this thread fills.
    static CURRENT: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

impl NativeMenu {
    fn build(target: &MenuTarget, extended: bool) -> Result<Self> {
        allow_dark_menus();
        let window = hidden_window()?;
        let mut flags = CMF_EXPLORE;
        let menu: Result<IContextMenu> = match target {
            MenuTarget::Items(paths) => {
                flags |= CMF_CANRENAME | CMF_ITEMMENU;
                Group::of(paths).and_then(|group| group.object(window))
            }
            MenuTarget::Background(path) => folder(path).and_then(|folder| {
                // SAFETY: the window belongs to this thread and outlives the menu.
                unsafe { folder.CreateViewObject(window) }.map_err(error)
            }),
        };
        if extended {
            flags |= CMF_EXTENDEDVERBS;
        }
        // SAFETY: the menu is filled by the object, on the thread it lives on.
        unsafe {
            let made = menu.and_then(|menu| {
                let handle = CreatePopupMenu().map_err(error)?;
                Ok((menu, handle))
            });
            let (menu, handle) = made.inspect_err(|_| _ = DestroyWindow(window))?;
            let native = Self {
                menu,
                handle,
                window,
            };
            native
                .menu
                .QueryContextMenu(handle, 0, FIRST_ID, LAST_ID, flags)
                .ok()
                .map_err(error)?;
            keep_work_folders();
            CURRENT.with_borrow_mut(|current| *current = Some(native.menu.clone()));
            Ok(native)
        }
    }

    /// Shows the menu and does what is chosen. Doesn't show it when the person has gone on to another program than
    /// `front`, or when the menu can't have the keyboard: it would then stay open whatever they press or click.
    fn run(&self, target: &MenuTarget, at: POINT, front: u32) -> Result<MenuChoice> {
        // SAFETY: plain questions and requests about windows, some of which may be gone: that only fails.
        let (before, chosen) = unsafe {
            let before = GetForegroundWindow();
            if process_of(before) != front {
                log::debug!("another program is in front now, so the context menu is not shown");
                return Ok(MenuChoice::Nothing);
            }
            let _ = SetForegroundWindow(self.window);
            if GetForegroundWindow() != self.window {
                log::warn!("the context menu can't get the keyboard, so it is not shown");
                return Ok(MenuChoice::Nothing);
            }
            let side = match GetSystemMetrics(SM_MENUDROPALIGNMENT) {
                0 => TPM_LEFTALIGN,
                _ => TPM_RIGHTALIGN, // tablets, for right-handed people
            };
            let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | side;
            let chosen = TrackPopupMenuEx(self.handle, flags.0, at.x, at.y, self.window, None).0;
            // Known trick for menus of windows that aren't in front: lets the switch away from it finish.
            let _ = PostMessageW(Some(self.window), WM_NULL, WPARAM(0), LPARAM(0));
            // The keyboard goes back to where it was, unless the person has clicked into another window.
            if GetForegroundWindow() == self.window {
                let _ = SetForegroundWindow(before);
            }
            (before, chosen as u32)
        };
        if chosen < FIRST_ID {
            return Ok(MenuChoice::Nothing);
        }
        let verb = self.verb(chosen).unwrap_or_default().to_ascii_lowercase();
        log::debug!("chosen in the context menu: {chosen} {verb:?}");
        let ours = |list: &[&str]| list.contains(&verb.as_str());
        if ours(&OURS) || ours(&OURS_FOR_FOLDERS) && opens_folders(target) {
            return Ok(MenuChoice::Ours(verb));
        }
        // Windows that the command opens belong to Bex's, so that they come up in front of it.
        // SAFETY: only returns a number.
        let ours = process_of(before) == unsafe { GetCurrentProcessId() };
        self.invoke(if ours { before } else { self.window }, chosen, at)
    }

    fn invoke(&self, owner: HWND, id: u32, at: POINT) -> Result<MenuChoice> {
        /// `CMIC_MASK_PTINVOKE`: `ptInvoke` is set.
        const POINT_IS_SET: u32 = 0x2000_0000;
        let offset = (id - FIRST_ID) as usize; // a number in place of a name is how commands without one are called
        let command = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: SEE_MASK_UNICODE | SEE_MASK_ASYNCOK | POINT_IS_SET,
            hwnd: owner,
            lpVerb: PCSTR(offset as *const u8),
            lpVerbW: PCWSTR(offset as *const u16),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: at,
            ..Default::default()
        };
        // SAFETY: the larger structure starts like the smaller one, and `cbSize` says which it is.
        let result = unsafe { self.menu.InvokeCommand((&raw const command).cast()) };
        match result.map_err(error) {
            Err(e) if e.is_cancelled() => Ok(MenuChoice::Nothing), // no to the administrator prompt
            Err(e) => Err(e),
            Ok(()) => Ok(MenuChoice::Done),
        }
    }

    /// Windows' own name for a command, the same in every language. Many have none.
    fn verb(&self, id: u32) -> Option<String> {
        let mut buffer = [0u16; 260];
        let offset = (id.checked_sub(FIRST_ID)?) as usize;
        let (start, length) = (buffer.as_mut_ptr().cast(), buffer.len() as u32);
        // SAFETY: with `GCS_VERBW` the buffer holds UTF-16, and the length counts its units.
        unsafe {
            self.menu
                .GetCommandString(offset, GCS_VERBW, None, PSTR(start), length)
        }
        .ok()?;
        Some(text(&buffer)).filter(|verb| !verb.is_empty())
    }

    fn items(&self, menu: HMENU, depth: u32) -> Vec<MenuItem> {
        // SAFETY: a question about a menu of ours.
        let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        let item = |at: u32| {
            let mut buffer = [0u16; 512];
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_ID | MIIM_STATE | MIIM_SUBMENU | MIIM_STRING,
                dwTypeData: PWSTR(buffer.as_mut_ptr()),
                cch: buffer.len() as u32,
                ..Default::default()
            };
            // SAFETY: the buffer is ours, and its length is passed along.
            unsafe { GetMenuItemInfoW(menu, at, true, &mut info) }.ok()?;
            let below = info.hSubMenu;
            let items = if below.is_invalid() || depth > 3 {
                Vec::new()
            } else {
                // "Send to" and "Open with" are empty until they are about to open.
                let place = LPARAM(at as isize);
                handle_menu_message(WM_INITMENUPOPUP, WPARAM(below.0 as usize), place);
                self.items(below, depth + 1)
            };
            let separator = info.fType.contains(MFT_SEPARATOR);
            Some(MenuItem {
                text: if separator { "".into() } else { text(&buffer) },
                verb: (!separator && below.is_invalid() && info.wID <= LAST_ID)
                    .then(|| self.verb(info.wID))
                    .flatten(),
                enabled: !separator && !info.fState.contains(MFS_DISABLED),
                items,
            })
        };
        (0..count).filter_map(item).collect()
    }
}

/// The process a window belongs to, 0 if there is none.
fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: writes a number of ours. A window that is gone leaves it at 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

/// Keeps the code of Windows' "Work Folders" loaded once a menu has loaded it.
///
/// It starts a thread for every menu and never ends it, in Explorer as well. Without this, its code would go away with
/// our thread while those threads still exist, and the first one to wake up would crash Bex.
fn keep_work_folders() {
    let mut module = HMODULE::default();
    // SAFETY: only counts one more user of a module that is there already. Fails if it isn't.
    let _ = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_PIN,
            w!("WorkfoldersShell.dll"),
            &mut module,
        )
    };
}

/// Whether the menu is for a folder, or several.
fn opens_folders(target: &MenuTarget) -> bool {
    match target {
        MenuTarget::Background(_) => true,
        MenuTarget::Items(paths) => paths.iter().all(|path| path.to_path_buf().is_dir()),
    }
}

/// Passes a message on to whoever fills and draws parts of the menu.
fn handle_menu_message(message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    // A copy: the handler may show a window, whose messages come through here again.
    let menu = CURRENT.with_borrow(|current| current.clone())?;
    let mut result = LRESULT(0);
    // SAFETY: called on the thread of the menu, with what Windows has just sent.
    unsafe {
        if let Ok(menu) = menu.cast::<IContextMenu3>() {
            menu.HandleMenuMsg2(message, w, l, Some(&mut result)).ok()?;
        } else {
            let menu = menu.cast::<IContextMenu2>().ok()?;
            menu.HandleMenuMsg(message, w, l).ok()?;
        }
    }
    Some(result)
}

extern "system" fn window_procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(
        message,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) && let Some(result) = handle_menu_message(message, w, l)
    {
        // The two that draw want to hear that it was done.
        return match message {
            WM_DRAWITEM | WM_MEASUREITEM => LRESULT(1),
            _ => result,
        };
    }
    // SAFETY: what Windows sent, passed on.
    unsafe { DefWindowProcW(window, message, w, l) }
}

fn hidden_window() -> Result<HWND> {
    static REGISTER: Once = Once::new();
    let class = w!("BexMenuOwner");
    // SAFETY: the class name is constant, and the procedure lives as long as the program.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(error)?.into();
        REGISTER.call_once(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_procedure),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW, // never on the taskbar
            class,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
        .map_err(error)
    }
}

/// Makes native menus dark when Windows is, as they are in Explorer.
///
/// Microsoft never documented this one. Every program with dark native menus uses it, and where it is missing, the
/// menus stay light.
fn allow_dark_menus() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        /// `SetPreferredAppMode(AllowDark)`.
        const SET_PREFERRED_APP_MODE: usize = 135;
        const ALLOW_DARK: i32 = 1;
        // The number has this meaning from 1903 on.
        if windows_build() < 18362 {
            return;
        }
        // SAFETY: function 135 of uxtheme.dll takes and returns a number in every build since 18362.
        unsafe {
            let Ok(module) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            else {
                return;
            };
            if let Some(function) =
                GetProcAddress(module, PCSTR(SET_PREFERRED_APP_MODE as *const u8))
            {
                let set: extern "system" fn(i32) -> i32 = std::mem::transmute(function);
                set(ALLOW_DARK);
            }
        }
    });
}

/// The build number of Windows. The usual question gives an old one to programs that don't name Windows 10 in their
/// manifest.
fn windows_build() -> u32 {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a structure of ours, which knows its size.
    let _ = unsafe { RtlGetVersion(&mut version) };
    version.dwBuildNumber
}
