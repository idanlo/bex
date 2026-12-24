//! "Copy details": all that is known about a refusal, on the clipboard.
//!
//! The PC that refuses a server is often a colleague's, and whoever can explain it sits elsewhere. So what is copied has to
//! be enough to name the cause without another question. It has no key, no secret and nothing out of a bucket.

use std::sync::Arc;

use bex_s3::Evidence;
use gpui::{App, ClipboardItem, ClipboardKind};

use crate::{commands::note, state::on_thread};

/// Copies them. `said` is the sentence that the person sees, and `address` the server's, for when nothing else is known.
/// `decided` is what was decided about certificates there: [`bex_s3::by_itself`].
pub(crate) fn copy(
    evidence: Option<Arc<Evidence>>,
    address: String,
    said: String,
    decided: String,
    cx: &mut App,
) {
    // It reads bex.exe, to say which one it is.
    let writing = on_thread(move || {
        let decided = if cfg!(windows) {
            decided.replace('\n', "\r\n")
        } else {
            decided
        };
        Ok(bex_s3::details(evidence.as_deref(), &address, &said) + &decided)
    });
    cx.spawn(async move |cx| match writing.await {
        Ok(text) => cx.update(|cx| {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
            note("Copied the details", cx);
        }),
        Err(error) => log::error!("can't copy the details: {error}"),
    })
    .detach();
}
