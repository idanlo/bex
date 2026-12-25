//! Every window hears of the first time it comes to the front, also when it opened behind another program's. The parts of
//! Bex that look at the disks and pins again then all rely on `observe_window_activation`.

use bex_platform::{Owner, hear_first_front};
use bex_workbench::Workbench;
use gpui::{App, Window};

pub fn follow(cx: &mut App) {
    cx.observe_new::<Workbench>(|_, window, _| {
        if let Some(window) = window {
            hear_first_front(owner(window));
        }
    })
    .detach();
}

pub fn owner(window: &Window) -> Owner {
    // Not for the whole file: `Window` has a method of its own with the same name.
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => Owner(handle.hwnd.get()),
        _ => Owner::NONE,
    }
}
