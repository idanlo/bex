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
