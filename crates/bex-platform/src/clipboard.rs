//! The clipboard: files in the form Explorer writes and reads, and text.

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

/// Copying and pasting, in both directions with every other program (windows-shell.md, section 9).
///
/// Use it for files, always: GPUI's clipboard can hold files too, but loses the difference between cut and copy. For
/// text either does. GPUI's reads on the main thread and waits there for the program that has the text.
///
/// # What the UI does with it
///
/// - Register [`on_change`](Self::on_change) once. When it calls, ask [`has_files`](Self::has_files) to enable Paste,
///   and [`files`](Self::files) to know which rows to dim: those that are among the paths while the intent is
///   [`FileIntent::Cut`]. This also covers files cut in another window or in Explorer, and rows stop being dimmed when
///   something else is copied. Nothing has to be remembered.
/// - Paste: ask for `files`, and copy or move. After a move that worked, call
///   [`files_were_moved`](Self::files_were_moved) with the same value.
/// - Esc after a cut: [`take_back`](Self::take_back).
/// - Explorer moves files that were cut here, but leaves the clipboard as it is, and nothing tells Bex. When the
///   [`Watcher`](crate::Watcher) says that dimmed rows are gone, call `take_back` too, or Paste stays enabled for files
///   that aren't there any more. It does nothing if something else was copied since.
/// - "Copy as path": [`set_text`](Self::set_text) with [`paths_as_text`].
pub trait Clipboard: Send + Sync {
    /// Whether there are files to paste. Quick, for enabling the Paste command.
    fn has_files(&self) -> bool;

    /// Puts files on the clipboard. Quick, and has to be called on the thread of the `owner` window.
    ///
    /// Fails if another program holds the clipboard for longer than about 100 ms.
    fn set_files(&self, owner: Owner, files: &FilesOnClipboard) -> Result<()>;

    /// Asks for the files on the clipboard, `None` if there are none. The program that owns them may be slow.
    fn files(&self, reply: Reply<Option<FilesOnClipboard>>);

    /// Empties the clipboard after files that were cut have been moved, so that a second paste doesn't look for them
    /// again, and rows that are dimmed anywhere no longer are. Asks. Does nothing for copies.
    ///
    /// Does nothing if something else is on the clipboard by now: moving can take a while. The program they were cut in
    /// deletes nothing, so files that were skipped stay where they are.
    fn files_were_moved(&self, files: FilesOnClipboard, reply: Reply<()>);

    /// Empties the clipboard if what Bex put there last is still on it. Quick, and on the thread of the `owner` window.
    fn take_back(&self, owner: Owner) -> Result<()>;

    /// Whether there is text to paste. Quick.
    fn has_text(&self) -> bool;

    /// Puts text on the clipboard. Quick, on the thread of the `owner` window, and fails like
    /// [`set_files`](Self::set_files). Lines may end with `\n`: other programs get `\r\n`.
    fn set_text(&self, owner: Owner, text: &str) -> Result<()>;

    /// Asks for the text on the clipboard, with `\n` between lines. `None` if there is none.
    fn text(&self, reply: Reply<Option<String>>);

    /// Calls back when the content changes, whoever changed it.
    fn on_change(&self, changed: Changed) -> Result<Registration>;
}

/// The text of "Copy as path": every path in quotes, one per line, as Explorer writes it.
pub fn paths_as_text<'a>(paths: impl IntoIterator<Item = &'a LocalPath>) -> String {
    let mut text = String::new();
    for path in paths {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push('"');
        text.push_str(&path.display());
        text.push('"');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_as_path() {
        let paths = [r"C:\a b.txt", r"\\nas\x"].map(|p| LocalPath::parse(p).unwrap());
        assert_eq!(paths_as_text(&paths[..1]), "\"C:\\a b.txt\"");
        assert_eq!(paths_as_text(&paths), "\"C:\\a b.txt\"\n\"\\\\nas\\x\"");
        assert_eq!(paths_as_text(&[]), "");
    }
}
