//! Bex ends and starts again with the same windows and tabs, for an update that is in place.

use bex_platform::process;
use gpui::{AnyWindowHandle, App, AppContext as _};

use crate::{Workbench, session};

/// Closes Bex and starts the `bex.exe` that is there now, which opens the same tabs. Whatever is asked before a window
/// closes is asked first, in every window, and nothing is closed before all of it is answered. One "no" and Bex goes on.
pub fn restart(cx: &mut App) {
    restart_with(process::start_again, cx);
}

pub(crate) type Start = fn() -> std::io::Result<()>;

pub(crate) fn restart_with(start: Start, cx: &mut App) {
    let windows = cx.windows();
    // It is called from inside the window with the button.
    cx.defer(move |cx| ask(windows, start, cx));
}

/// Goes on with the next window. After the last one Bex starts again.
fn ask(mut windows: Vec<AnyWindowHandle>, start: Start, cx: &mut App) {
    while let Some(window) = windows.pop() {
        let rest = windows.clone();
        let asked = window.update(cx, |_, window, cx| {
            let Some(workbench) = Workbench::of(window, cx) else {
                return false;
            };
            let is_last = rest.is_empty();
            let then = Box::new(move |cx: &mut App| ask(rest, start, cx));
            Workbench::ask_before_restart(&workbench, is_last, then, window, cx);
            true
        });
        // Otherwise it was closed meanwhile, or it has nothing to ask.
        if matches!(asked, Ok(true)) {
            return;
        }
    }
    leave(start, cx);
}

fn leave(start: Start, cx: &mut App) {
    session::restarts(true, cx);
    // While there are windows, this is the program in front, and the new one may come to the front too.
    let started = cx.background_spawn(async move { start() });
    cx.spawn(async move |cx| {
        let started = started.await;
        cx.update(|cx| match started {
            Ok(()) => {
                for window in cx.windows() {
                    window
                        .update(cx, |_, window, _| window.remove_window())
                        .ok();
                }
            }
            Err(error) => {
                log::error!("the new bex.exe can't be started: {error}");
                session::restarts(false, cx);
                if let Some(workbench) = session::last_workbench(cx) {
                    workbench.update(cx, |workbench, cx| {
                        workbench.say(
                            "Bex couldn\u{2019}t start again. Close it and open it yourself.",
                            cx,
                        );
                    });
                }
            }
        });
    })
    .detach();
}
