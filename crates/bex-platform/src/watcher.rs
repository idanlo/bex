//! Noticing what other programs do to a folder.

use bex_core::{dir::Notice, error::Result, path::LocalPath};

use crate::Registration;

/// What a watched folder reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEvent {
    /// Items changed. Hand them to `bex_core::dir::Dir::notice` as they are.
    ///
    /// Only the difference is reported: a file that came and went isn't in it, and one that a program saved by putting
    /// a new file in its place is `Modified`. Each name is in it once.
    Changed(Vec<Notice>),
    /// The folder can't be watched any more, or never could: it was deleted, the share went away or refuses, the stick
    /// was pulled out. Nothing comes after this.
    ///
    /// Read the folder once more to find out whether it is still there. If it is, it has to be refreshed by other
    /// means: when the window is activated and after our own operations.
    ///
    /// **A share that accepts and then tells nothing doesn't show here.** There are such servers, and nobody can know
    /// before something has changed. [`Watcher::check`] is for them.
    Gone,
}

/// Watches folders that are on screen (windows-shell.md, section 12). Every folder has a thread of its own,
/// `bex-watch`, which sleeps until something happens.
pub trait Watcher: Send + Sync {
    /// Watches one folder, without the ones below it, until the registration is dropped. Returns at once: a folder
    /// that can't be watched reports [`WatchEvent::Gone`].
    ///
    /// **Call it before the folder is listed**, or in the same moment. What is added, removed or renamed from this call on
    /// is reported, also while the watching thread is still starting, which takes a moment on a share. New contents of a
    /// file are reported from the end of that moment on.
    ///
    /// `on_event` runs on the watching thread, at most every 50 ms. While changes keep coming, the time between
    /// two calls grows to 500 ms. `bex_core::dir::WeakDir` is the right thing to hold in it. One last call may be under
    /// way while the registration is dropped.
    ///
    /// A watched folder can be renamed and deleted by others, and doesn't stop Windows from ejecting its drive.
    fn watch(
        &self,
        folder: &LocalPath,
        on_event: Box<dyn Fn(WatchEvent) + Send + Sync>,
    ) -> Result<Registration>;

    /// Looks whether folders have changed without a word. **Call it when a window is activated.** Quick: the watching
    /// threads do the asking.
    ///
    /// Many servers and NAS boxes tell only part of what happens in a folder, or nothing, and so do virtual drives. So
    /// every watched folder is asked for its date, and reports [`Notice::Rescan`] if something was added, removed or
    /// renamed since the last look that it didn't tell. On a network drive also if it did, because there may have been
    /// more. A file that only got new contents doesn't change the date of its folder: that shows after a refresh, as in
    /// Explorer. **It is a help and no guarantee:** some virtual drives go on giving an old date until somebody lists the
    /// folder (the shared folders of the test machines do), and there nothing but reading the folder again finds out.
    fn check(&self) {}
}
