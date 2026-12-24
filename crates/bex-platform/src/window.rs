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
