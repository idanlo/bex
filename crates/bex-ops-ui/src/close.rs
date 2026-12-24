//! "2 operations are still running.": what happens to them when the last window closes.

use std::time::Duration;

use bex_workbench::{CloseDecision, register_close_guard};
use gpui::App;

use crate::{model, text};

/// How long the program stays after its last window for copies to stop and to remove their half files.
const STOPPING: Duration = Duration::from_secs(5);

/// Asks before the last window takes running operations with it. Another window goes on showing them.
pub(crate) fn init(cx: &mut App) {
    register_close_guard(
        0,
        |_, _, cx| {
            let running =
                model::get(cx).map_or(0, |operations| operations.read(cx).all_unfinished());
            if running == 0 || cx.windows().len() > 1 {
                return CloseDecision::Close;
            }
            CloseDecision::Ask {
                title: format!(
                    "{} {} still running.",
                    text::operations(running),
                    if running == 1 { "is" } else { "are" }
                )
                .into(),
                message: "What is done so far stays as it is. The rest is not done.".into(),
                confirm: if running == 1 {
                    "Cancel it and close"
                } else {
                    "Cancel them and close"
                }
                .into(),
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
