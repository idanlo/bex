//! What GPUI does not do with a window.

use crate::Owner;

/// Puts `window` right behind `front`. Neither gets the keyboard, and nothing moves.
///
/// Quick, for the thread that owns the windows. Windows calls the window's procedure before this returns, so it must
/// not run inside an update of GPUI: call it from a `cx.spawn` task, between two updates.
pub fn place_behind(window: Owner, front: Owner) {
    #[cfg(windows)]
    if window != Owner::NONE && front != Owner::NONE {
        use windows::Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SetWindowPos,
            },
        };
        // SAFETY: a handle of a window that is gone is an error, and nothing is pointed to.
        let placed = unsafe {
            SetWindowPos(
                HWND(window.0 as *mut _),
                Some(HWND(front.0 as *mut _)),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
        };
        if let Err(error) = placed {
            log::warn!("could not put a window behind another one: {error}");
        }
    }
    #[cfg(not(windows))]
    let _ = (window, front);
}

/// Whether Windows still knows that this window wants the Mica of a window with tabs. A program that changes the frames of
/// other windows can have taken it away, and then the person sees through the window. True where nobody can say.
///
/// Quick: a question about the window alone, as GPUI asks them too.
pub fn keeps_mica(window: Owner) -> bool {
    #[cfg(windows)]
    if window != Owner::NONE {
        use windows::Win32::{
            Foundation::HWND,
            Graphics::Dwm::{
                DWM_SYSTEMBACKDROP_TYPE, DWMSBT_TABBEDWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
                DwmGetWindowAttribute,
            },
        };
        let mut kind = DWM_SYSTEMBACKDROP_TYPE::default();
        // SAFETY: Windows writes one number of the size it is told.
        let asked = unsafe {
            DwmGetWindowAttribute(
                HWND(window.0 as *mut _),
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw mut kind).cast(),
                size_of_val(&kind) as u32,
            )
        };
        // Only a Windows that has no Mica either doesn't know the question.
        return asked.is_ok() && kind == DWMSBT_TABBEDWINDOW;
    }
    #[cfg(not(windows))]
    let _ = window;
    true
}

/// Whether the window is on another of Windows' desktops than the one the person looks at. False where nobody can say.
///
/// Quick: a question about the window alone, without COM.
pub fn is_on_another_desktop(window: Owner) -> bool {
    #[cfg(windows)]
    if window != Owner::NONE {
        use windows::Win32::{
            Foundation::HWND,
            Graphics::Dwm::{DWM_CLOAKED_SHELL, DWMWA_CLOAKED, DwmGetWindowAttribute},
        };
        let mut cloaked = 0u32;
        // SAFETY: Windows writes one number of the size it is told.
        let asked = unsafe {
            DwmGetWindowAttribute(
                HWND(window.0 as *mut _),
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of_val(&cloaked) as u32,
            )
        };
        return asked.is_ok() && cloaked & DWM_CLOAKED_SHELL != 0;
    }
    #[cfg(not(windows))]
    let _ = window;
    false
}

/// Makes sure that a new window hears of the first time it comes to the front.
///
/// Windows makes a window the active one of its thread when it is shown, also behind the program that the person works in,
/// and says so with `WM_ACTIVATE`. When the person comes to it, it has been active all along: Windows only has its frame
/// painted anew (`WM_NCACTIVATE`), and GPUI tells nobody. This sends the missing `WM_ACTIVATE` then. Seen on Windows 11 on
/// 24 Dec 2026.
///
/// Quick, for the thread that owns the window. Costs a comparison for each message.
pub fn hear_first_front(window: Owner) {
    #[cfg(windows)]
    if window != Owner::NONE {
        use windows::Win32::Foundation::HWND;
        // SAFETY: `first_front::hear` has the right signature, and takes itself off before the window is gone.
        let hears = unsafe { first_front::set(HWND(window.0 as *mut _), first_front::KNOWN) };
        if !hears {
            log::warn!(
                "a window that opens behind another one will miss when it comes to the front"
            );
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
mod first_front {
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                GetForegroundWindow, WA_ACTIVE, WM_ACTIVATE, WM_NCACTIVATE, WM_NCDESTROY,
            },
        },
    };

    const ID: usize = 1;

    // What Windows keeps for us with the window.
    /// Whoever listens to the window knows whether it is in front.
    pub const KNOWN: usize = 0;
    /// It was called active while another program was in front.
    const EARLY: usize = 1;

    /// # Safety
    /// Only on the thread of the window.
    pub unsafe fn set(window: HWND, state: usize) -> bool {
        // SAFETY: the caller's. A second call only changes the state.
        unsafe { SetWindowSubclass(window, Some(hear), ID, state) }.as_bool()
    }

    unsafe extern "system" fn hear(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        state: usize,
    ) -> LRESULT {
        // SAFETY: Windows calls this on the thread of the window, which is alive. Nothing is pointed to.
        unsafe {
            match message {
                WM_ACTIVATE => {
                    let is_active = wparam.0 & 0xffff != 0;
                    let is_early = is_active && GetForegroundWindow() != window;
                    set(window, if is_early { EARLY } else { KNOWN });
                }
                WM_NCACTIVATE
                    if state == EARLY && wparam.0 != 0 && GetForegroundWindow() == window =>
                {
                    set(window, KNOWN);
                    log::debug!("a window that opened behind another one is in front now");
                    let painted = DefSubclassProc(window, message, wparam, lparam);
                    // Not posted: the click may be on another window of Bex, which is made active right after this. A
                    // late message would take the keyboard back from it.
                    DefSubclassProc(window, WM_ACTIVATE, WPARAM(WA_ACTIVE as usize), LPARAM(0));
                    return painted;
                }
                WM_NCDESTROY => _ = RemoveWindowSubclass(window, Some(hear), ID),
                _ => {}
            }
            DefSubclassProc(window, message, wparam, lparam)
        }
    }
}
