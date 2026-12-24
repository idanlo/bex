//! Files on the clipboard, in the form Explorer writes and reads. Text stays with GPUI's own clipboard.

use bex_core::{error::Result, path::LocalPath};

use crate::{Changed, Owner, Registration, Reply};

/// What pasting is meant to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIntent {
    /// Ctrl+C: pasting copies.
    Copy,
    /// Ctrl+X: pasting moves.
    Cut,
}

/// Files that were copied or cut, here or in another program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesOnClipboard {
    /// Absolute paths.
    pub paths: Vec<LocalPath>,
    /// Copy or move.
    pub intent: FileIntent,
}

/// Copying and pasting files, in both directions with every other program (windows-shell.md, section 9).
///
/// GPUI's clipboard can hold files too, but loses the difference between cut and copy.
pub trait Clipboard: Send + Sync {
    /// Whether there are files to paste. Quick, for enabling the Paste command.
    fn has_files(&self) -> bool;

    /// Puts files on the clipboard. Quick, and has to be called on the thread of the `owner` window.
    ///
    /// Fails if another program holds the clipboard for longer than about 100 ms.
    fn set_files(&self, owner: Owner, files: &FilesOnClipboard) -> Result<()>;

    /// Asks for the files on the clipboard, `None` if there are none. The program that owns them may be slow.
    fn files(&self, reply: Reply<Option<FilesOnClipboard>>);

    /// Tells the program the files were cut in that Bex has moved them, and empties the clipboard, so that a second
    /// paste doesn't look for them again. Asks. Not for copies.
    fn files_were_moved(&self, reply: Reply<()>);

    /// Calls back when the content changes, so that rows that were cut stop being dimmed.
    fn on_change(&self, changed: Changed) -> Result<Registration>;
}
