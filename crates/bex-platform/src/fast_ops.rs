//! Moves and copies that Windows does in one call.

use std::ops::ControlFlow;

use bex_core::{error::Result, job::JobCtl, path::LocalPath};

/// The quick ways to rename and copy files on disks and shares (windows-shell.md, section 8).
///
/// `LocalBackend` is built on it. The operations engine uses it directly for its pause and progress.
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
}
