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

/// What pasting makes a new file of, when there are no files on the clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pasted {
    /// A PNG file.
    Picture(Vec<u8>),
    /// Text, its line ends as they are.
    Text(String),
}

/// Copying and pasting, in both directions with every other program (windows-shell.md, section 9).
///
/// Use it for files, always: GPUI's clipboard can hold files too, but loses the difference between cut and copy. For
/// text either does. GPUI's reads on the main thread and waits there for the program that has the text.
///
/// # What the UI does with it
///
/// - Register [`on_change`](Self::on_change) once. When it calls, ask [`has_files`](Self::has_files) to enable Paste,
///   and [`cut_files`](Self::cut_files) to know which rows to dim. This also covers files cut in another window or in
///   Explorer, and rows stop being dimmed when something else is copied. Nothing has to be remembered. Never ask
///   [`files`](Self::files) because of a change: it reads at once, which makes the copy of the other program fail.
/// - Paste: ask for `files`, and copy or move. After a move that worked, call
///   [`files_were_moved`](Self::files_were_moved) with the same value.
/// - Esc after a cut: [`take_back`](Self::take_back).
/// - Explorer pastes files that were cut here: nothing to do. It says when it has moved them, and the clipboard is emptied
///   then, so that the next paste doesn't move new files that have the same names. Some programs move them without a
///   word. For those, call `take_back` too when the [`Watcher`](crate::Watcher) says that dimmed rows are gone. It does
///   nothing if something else was copied since.
/// - "Copy as path": [`set_text`](Self::set_text) with [`paths_as_text`].
pub trait Clipboard: Send + Sync {
    /// Whether there are files to paste. Quick, for enabling the Paste command.
    fn has_files(&self) -> bool;

    /// Puts files on the clipboard. Has to be called on the thread of the `owner` window. Takes less than a millisecond,
    /// or a few for the first cut, unless another program holds the clipboard: then up to 100 ms, after which it fails.
    ///
    /// Files that were cut belong to that thread, which other programs ask for them. They stay on the clipboard when the
    /// `owner` window is closed, but not when Bex ends without closing it. Copied files stay in any case. When another
    /// program has moved the files, the clipboard is emptied, unless Bex has ended by then.
    fn set_files(&self, owner: Owner, files: &FilesOnClipboard) -> Result<()>;

    /// Asks for the files on the clipboard, `None` if there are none. The program that owns them may be slow. For
    /// pasting: see [`cut_files`](Self::cut_files) for what to do after a change.
    fn files(&self, reply: Reply<Option<FilesOnClipboard>>);

    /// Asks for the files that were cut, `None` if what is on the clipboard was not cut. Files that were cut here are
    /// known at once. For another program's it takes a third of a second or more: they are read only when nobody uses the
    /// clipboard, so that the other program's copy neither fails nor waits. If it changes meanwhile, the answer is about
    /// the new content.
    fn cut_files(&self, reply: Reply<Option<FilesOnClipboard>>);

    /// Empties the clipboard after files that were cut have been moved, so that a second paste doesn't look for them
    /// again, and rows that are dimmed anywhere no longer are. Asks. Does nothing for copies.
    ///
    /// Does nothing if something else is on the clipboard by now: moving can take a while. The program they were cut in
    /// deletes nothing, so files that were skipped stay where they are.
    fn files_were_moved(&self, files: FilesOnClipboard, reply: Reply<()>);

    /// Empties the clipboard if what Bex put there last is still on it. Quick, and on the thread of the `owner` window. If
    /// another program is reading it right now, it is emptied a moment later.
    fn take_back(&self, owner: Owner) -> Result<()>;

    /// Whether there is a picture or text and no files. Quick, for enabling the Paste command.
    fn has_content(&self) -> bool;

    /// Asks for the picture on the clipboard, or else the text. `None` if there are files, or neither. The program that
    /// owns it may be slow. More than 256 MB is an error.
    fn content(&self, reply: Reply<Option<Pasted>>);

    /// Whether there is text to paste. Quick.
    fn has_text(&self) -> bool;

    /// Puts text on the clipboard. On the thread of the `owner` window, as quick as [`set_files`](Self::set_files), and
    /// fails like it. Lines may end with `\n`: other programs get `\r\n`.
    fn set_text(&self, owner: Owner, text: &str) -> Result<()>;

    /// Asks for the text on the clipboard, with `\n` between lines. `None` if there is none.
    fn text(&self, reply: Reply<Option<String>>);

    /// Calls back when the content changes, whoever changed it. Registering returns at once.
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
