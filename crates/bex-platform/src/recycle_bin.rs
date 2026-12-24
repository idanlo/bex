//! The recycle bin.

use bex_core::{
    error::{Error, Result},
    job::JobCtl,
    path::LocalPath,
};

/// What became of one item that was to be recycled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recycled {
    /// Where it was.
    pub from: LocalPath,
    /// Where it is in the bin, needed for [`RecycleBin::restore`]. Or why it is still where it was.
    pub result: Result<LocalPath>,
}

/// Whether an item can go to the recycle bin. The confirmation says something different for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recyclable {
    /// Yes, and it can be brought back.
    Yes,
    /// There is no bin here, as on shares and many USB sticks, or it is turned off.
    NoBin,
    /// There is one, but the item is larger than what it may hold.
    TooLarge,
}

/// Deleting in a way that can be undone (windows-shell.md, section 8). All methods block.
///
/// Windows deletes for good, without a word, when an item doesn't fit in a bin. An implementation must refuse instead.
pub trait RecycleBin: Send + Sync {
    /// Whether an item would go to a bin. Ask before the confirmation is shown: its text depends on it. For a folder
    /// this measures what is in it, up to the size of the bin.
    fn can_recycle(&self, path: &LocalPath) -> Result<Recyclable>;

    /// Moves items to the bin. Never deletes for good: an item for which there is no bin fails with
    /// `Unsupported`, and one that is too large with `Reason::TooLarge`. Together they have to fit as well, because a
    /// full bin makes room by dropping its oldest items.
    ///
    /// `Err` means nothing was done. Cancelling keeps what was recycled so far, and the rest is missing in the answer.
    /// Counts each item in `job.stats` when it is in the bin, because one call can take a minute.
    fn recycle(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Recycled>>;

    /// Puts recycled items back. Returns why, for each that could not be.
    ///
    /// Fails with `AlreadyExists` if something else has the name now.
    fn restore(&self, items: &[Recycled]) -> Result<Vec<Result<()>>>;

    /// Makes room for items that [`recycle`](Self::recycle) may not touch, and returns the place for each. The caller then
    /// moves them there with [`FastOps::as_administrator`](crate::FastOps::as_administrator). They end up in the bin of
    /// this person, whoever the administrator is.
    ///
    /// Refuses the same items as `recycle`, with the same errors. A place that stays empty has to be given back with
    /// [`forget`](Self::forget).
    fn make_room(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Result<LocalPath>>> {
        let _ = (items, job);
        Err(Error::unsupported())
    }

    /// Clears up after an item that never came to its place in the bin, or that somebody has moved out of there.
    fn forget(&self, place: &LocalPath) {
        let _ = place;
    }
}
