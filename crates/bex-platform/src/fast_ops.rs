//! Moves and copies that Windows does in one call.

use std::ops::ControlFlow;

use bex_core::{
    entry::Entry,
    error::{Error, Result},
    job::JobCtl,
    name::Name,
    path::LocalPath,
};

use crate::Owner;

/// What a file is called while its new content is written next to it: `report.pdf.bex-partial`.
///
/// A folder view can leave out names that end like this. One that stays behind means that Bex was killed in the middle.
pub const PARTIAL_SUFFIX: &str = ".bex-partial";

/// The quick ways to rename and copy files on disks and shares (windows-shell.md, section 8).
///
/// The operations engine uses it for what the `Backend` interface has no words for: Windows' own copy, links, whether
/// two paths are one file, who has a file open.
///
/// Everything here blocks. Nothing here follows a link that is the item itself.
pub trait FastOps: Send + Sync {
    /// Renames or moves within a volume in one step. Blocks.
    ///
    /// `AlreadyExists` if the target exists and `replace` is false. `Unsupported` if it is on another volume.
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()>;

    /// Copies one file with its times, attributes and streams. Blocks.
    ///
    /// `progress` gets the bytes copied so far. Pausing and cancelling through `job` work within the file. A copy that
    /// did not finish leaves nothing behind.
    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()>;

    /// [`copy`](Self::copy) for a caller that knows the file from a listing, which saves asking for it once more.
    ///
    /// With `replace`, the old file stays complete until the new one is, also when this fails.
    fn copy_known(
        &self,
        from: &LocalPath,
        known: &Entry,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let _ = known;
        self.copy(from, to, replace, job, progress)
    }

    /// Makes the same symbolic link or junction somewhere else. What it leads to is not touched, and not looked at.
    ///
    /// `AccessDenied` for symbolic links when Windows wants an administrator or its developer mode for that.
    fn copy_link(&self, from: &LocalPath, to: &LocalPath) -> Result<()> {
        let _ = (from, to);
        Err(Error::unsupported())
    }

    /// Whether the item is a link or junction right now. Asked before going into a folder that will be emptied, since
    /// the listing it comes from may be minutes old.
    fn is_link(&self, path: &LocalPath) -> Result<bool> {
        let _ = path;
        Err(Error::unsupported())
    }

    /// Fails like [`delete`](Self::delete) would for want of permission, and deletes nothing. For a folder, before what
    /// is in it goes one by one.
    fn may_delete(&self, path: &LocalPath) -> Result<()> {
        let _ = path;
        Ok(())
    }

    /// Deletes one file, link or empty folder for good, also a read-only one. A link goes, what it leads to stays.
    fn delete(&self, path: &LocalPath) -> Result<()> {
        let _ = path;
        Err(Error::unsupported())
    }

    /// Deletes a file of which `copy` was just made: the last step of a move to another volume. The copy gets the date
    /// on which the original was created, because after a move it is still the same file.
    ///
    /// `Changed` if the file isn't the `known` one any more, or if the copy isn't there in full, and `AlreadyExists` if
    /// the two are one file with two paths. Then nothing is deleted.
    fn delete_original(&self, path: &LocalPath, known: &Entry, copy: &LocalPath) -> Result<()> {
        let _ = (path, known, copy);
        Err(Error::unsupported())
    }

    /// Whether two paths lead to one item: through links, a mapped letter, a substituted drive, or because one server
    /// has two names. Both have to exist. Two hard links to one file are two items.
    fn is_same(&self, a: &LocalPath, b: &LocalPath) -> Result<bool> {
        let _ = (a, b);
        Err(Error::unsupported())
    }

    /// Whether `place` is `folder` or anywhere below it, found out as in [`is_same`](Self::is_same).
    fn is_inside(&self, place: &LocalPath, folder: &LocalPath) -> Result<bool> {
        let _ = (place, folder);
        Err(Error::unsupported())
    }

    /// The names of the programs that have a file open, as Task Manager shows them. Empty if nobody knows.
    fn used_by(&self, path: &LocalPath) -> Vec<String> {
        let _ = path;
        Vec::new()
    }

    /// Does what needs an administrator, after Windows has asked for one. One question for all tasks.
    ///
    /// `Err` with kind `Cancelled` if the person said no. Otherwise one result per task.
    fn as_administrator(&self, owner: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
        let _ = (owner, tasks);
        Err(Error::unsupported())
    }
}

/// Something for [`FastOps::as_administrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdminTask {
    /// Copies an item with everything in it.
    Copy {
        /// What.
        from: LocalPath,
        /// The folder it goes into.
        into: LocalPath,
        /// Its name there.
        name: Name,
        /// Replace a file that has the name. Otherwise that is `AlreadyExists`.
        replace: bool,
    },
    /// Moves or renames an item.
    Move {
        /// What.
        from: LocalPath,
        /// The folder it goes into.
        into: LocalPath,
        /// Its name there.
        name: Name,
        /// Replace a file that has the name. Otherwise that is `AlreadyExists`.
        replace: bool,
    },
    /// Deletes an item for good, with everything in it.
    Delete(LocalPath),
    /// Makes an empty folder.
    NewFolder {
        /// Where.
        into: LocalPath,
        /// Its name.
        name: Name,
    },
    /// Makes an empty file.
    NewFile {
        /// Where.
        into: LocalPath,
        /// Its name.
        name: Name,
    },
}
