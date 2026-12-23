//! Noticing what other programs do to a folder.

use bex_core::{dir::Notice, error::Result, path::LocalPath};

use crate::Registration;

/// What a watched folder reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEvent {
    /// Items changed. Hand them to `bex_core::dir::Dir::notice` as they are.
    Changed(Vec<Notice>),
    /// The folder can't be watched any more, or never could: it was deleted, the share went away, the stick was pulled
    /// out. Nothing comes after this.
    Gone,
}

/// Watches folders that are on screen (windows-shell.md, section 12), on a thread of its own, `bex-watch`.
pub trait Watcher: Send + Sync {
    /// Watches one folder, without the ones below it, until the registration is dropped. Returns at once: a folder
    /// that can't be watched reports [`WatchEvent::Gone`].
    ///
    /// `on_event` runs on the watching thread, at most every 50 ms and every 500 ms while changes keep coming.
    /// `bex_core::dir::WeakDir` is the right thing to hold in it.
    fn watch(
        &self,
        folder: &LocalPath,
        on_event: Box<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<Registration>;
}
