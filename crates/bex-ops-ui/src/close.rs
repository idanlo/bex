//! "2 operations are still running.": what happens to them when the last window closes.

use std::time::Duration;

use bex_workbench::{CloseDecision, OnWait, Workbench, register_close_guard};
use gpui::{AnyWindowHandle, App, Context, Window};

use crate::{
    flyout::OpenedBy,
    model::{self, Operations},
    status, text,
};

/// How long the program stays after its last window for copies to stop and to remove their half files.
const STOPPING: Duration = Duration::from_secs(5);

/// Asks before the last window takes running operations with it. Another window goes on showing them.
pub(crate) fn init(cx: &mut App) {
    register_close_guard(
        0,
        |workbench, _, cx| {
            let Some(operations) = model::get(cx) else {
                return CloseDecision::Close;
            };
            let running = operations.update(cx, |operations, _| {
                // It is asked again, so the answer of last time is over.
                operations.closing = None;
                operations.all_unfinished()
            });
            let restarts = workbench.read(cx).is_restarting();
            if running == 0 || !restarts && cx.windows().len() > 1 {
                return CloseDecision::Close;
            }
            let (are, them) = match running {
                1 => ("is", "it"),
                _ => ("are", "them"),
            };
            let title = format!("{} {are} still running.", text::operations(running)).into();
            let message =
                format!("If you cancel {them}, what is done so far stays as it is.").into();
            if restarts {
                return CloseDecision::Ask {
                    title,
                    message,
                    confirm: format!("Cancel {them} and restart").into(),
                };
            }
            CloseDecision::AskOrWait {
                title,
                message,
                wait: "Finish, then close".into(),
                on_wait: OnWait(finish_then_close),
                confirm: format!("Cancel {them} and close").into(),
                stay: "Keep Bex open".into(),
            }
        },
        cx,
    );
    // The person has agreed, or there was nothing to ask. A process that just ends would leave half a file behind.
    cx.on_app_quit(|cx| {
        let engine = crate::engine(cx);
        async move {
            if let Some(engine) = engine {
                engine.cancel_all();
                engine.wait_idle(STOPPING);
            }
        }
    })
    .detach();
}

fn finish_then_close(window: &mut Window, cx: &mut App) {
    let Some(operations) = model::get(cx) else {
        return;
    };
    let id = window.window_handle().window_id();
    operations.update(cx, |operations, cx| {
        operations.closing = Some(id);
        // The last one can have ended while the question was on the screen.
        operations.close_when_done(false, cx);
        cx.notify();
    });
    // One that waits for an answer would wait for ever unseen.
    status::show_flyout(OpenedBy::Answer, window, cx);
}

impl Operations {
    /// Closes the window that waits for it, once nothing runs any more. After a failure it stays open: nobody would ever
    /// know.
    pub(crate) fn close_when_done(&mut self, failed: bool, cx: &mut Context<Self>) {
        if failed {
            self.closing = None;
        }
        if self.all_unfinished() > 0 {
            return;
        }
        let closing = self.closing.take();
        let windows: Vec<AnyWindowHandle> = cx.windows();
        let window = windows
            .into_iter()
            .find(|window| Some(window.window_id()) == closing);
        if let Some(window) = window {
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, cx| Workbench::close_window(window, cx))
                    .ok();
            });
        }
    }
}
