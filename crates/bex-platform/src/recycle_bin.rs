//! The recycle bin.

use bex_core::{error::Result, job::JobCtl, path::LocalPath};

/// What became of one item that was to be recycled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recycled {
    /// Where it was.
    pub from: LocalPath,
    /// Where it is in the bin, needed for [`RecycleBin::restore`]. Or why it is still where it was.
    pub result: Result<LocalPath>,
}

/// Deleting in a way that can be undone (windows-shell.md, section 8). All methods block.
///
/// Windows deletes for good, without a word, when an item doesn't fit in a bin. An implementation must refuse instead.
pub trait RecycleBin: Send + Sync {
    /// Whether an item would go to a bin. Ask before the confirmation is shown: its text depends on it.
    fn can_recycle(&self, path: &LocalPath) -> Result<bool>;

    /// Moves items to the bin. Never deletes for good: an item for which there is no bin fails with `Unsupported`.
    ///
    /// `Err` means nothing was done. Cancelling keeps what was recycled so far, and the rest is missing in the answer.
    /// Counts each item in `job.stats` when it is in the bin, because one call can take a minute.
    fn recycle(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Recycled>>;

    /// Puts recycled items back. Returns why, for each that could not be.
    ///
    /// Fails with `AlreadyExists` if something else has the name now.
    fn restore(&self, items: &[Recycled]) -> Result<Vec<Result<()>>>;
}
