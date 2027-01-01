//! What previews are made of besides pixels: lines, blocks, tables, trees and cards.
//!
//! These are first drafts, written so that providers can be built side by side. Each part has one owner, who shapes it
//! to what the format needs; the preview pane, which draws them, is written after and follows what is here.
//!
//! | Types | Owner |
//! | --- | --- |
//! | [`TextDoc`], [`TreeDoc`], [`InfoCard`], [`WebDoc`] | The pipeline, text and image providers |
//! | [`Block`], [`TableDoc`] | The document providers (DOCX, Markdown, spreadsheets, CSV) |
//!
//! # Documents the UI scrolls through
//!
//! [`TextDoc`] and [`TableDoc`] stand for files far larger than memory, drawn by a virtual list on the main thread,
//! which must never wait. So both work the same way: *quick* methods answer from memory and return `None` for what is
//! not loaded; `fetch` blocks, runs on a worker, and makes a range available. The pipeline calls `fetch` and tells the
//! UI to draw again.

use std::{ops::Range, sync::Arc};

use bex_core::entry::Time;

use crate::api::{Bitmap, Cancel, Fail};
pub use crate::columns::{Column, Word, columns, is_number};

/// Why a text ends before its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// It is long, and this is its first part. All of these lines are whole.
    AfterLine,
    /// It is long, and this is its first part. The last of these lines goes on.
    InLine,
    /// Reading failed on the way. This is what came before; the last line may go on.
    Unreadable,
}

/// Text shown line by line: plain text, code, logs, and bytes as hex.
pub trait TextDoc: Send + Sync {
    /// Lines found so far, and whether the whole file has been indexed. Quick. Grows while indexing goes on.
    fn line_count(&self) -> (u64, bool);

    /// About how many lines there are in all, while [`line_count`](Self::line_count) only knows a part of them. `None`
    /// where that is not known, or will be in a moment. Quick.
    fn about_lines(&self) -> Option<u64> {
        None
    }

    /// How many lines a view makes room for: those found so far, and more or less as many as are still to come. Showing
    /// one that is not found yet is a matter of [`fetch`](Self::fetch). Always more than were found while the rest was not
    /// looked at, so ask for those only when somebody has scrolled: finding one more line can take the whole file. Quick.
    fn lines_to_scroll(&self) -> u64 {
        self.line_count().0
    }

    /// Whether the last of [`lines_to_scroll`](Self::lines_to_scroll) stands for the end of the file, and not only for how
    /// far one can go at a time. Quick.
    fn scrolls_to_end(&self) -> bool {
        true
    }

    /// Whether this line may be there but was not found yet, and finding it has not failed. Quick.
    fn may_come(&self, line: u64) -> bool {
        let _ = line;
        false
    }

    /// The lines of `range` that are in memory, `None` in the place of each that is not. Quick.
    fn lines(&self, range: Range<u64>) -> Vec<Option<TextLine>>;

    /// Loads and decodes `range`, and counts lines up to its end if that has not happened. Blocks.
    ///
    /// Past the lines found so far it goes on counting, so asking for the lines after the last known one is how a view
    /// over S3 finds out whether there are more.
    fn fetch(&self, range: Range<u64>, cancel: &Cancel) -> Result<(), Fail>;

    /// All of a line that [`TextLine::cut`] says is longer, up to `most` bytes of it, for the clipboard. `None` where
    /// lines are never cut. Blocks.
    fn whole_line(&self, line: u64, most: usize, cancel: &Cancel) -> Result<Option<String>, Fail> {
        let _ = (line, most, cancel);
        Ok(None)
    }

    /// Whether [`fetch`](Self::fetch) would bring something new for `range`: lines that are missing or not coloured yet.
    /// Quick. The pipeline asks before it wakes a worker.
    fn wants(&self, range: Range<u64>) -> bool {
        self.lines(range).iter().any(Option::is_none)
    }

    /// The same text in another encoding, one of [`ENCODINGS`], after the person said that the guess was wrong. `None`
    /// where there is no choice, as in the hex view. Quick; the first lines have to be fetched again.
    fn reopen_as(&self, encoding: &str) -> Option<Arc<dyn TextDoc>> {
        let _ = encoding;
        None
    }

    /// Whether the text goes on after these lines, and the rest can't be had. Say so. Quick.
    fn cut(&self) -> Option<Cut> {
        None
    }

    /// Whether this is the text of a whole file that can be edited: not too long, and in an encoding that is known and not
    /// guessed. Quick. It may turn out to be wrong when all of the file is read.
    fn is_editable(&self) -> bool {
        false
    }

    /// The encoding in use, as the footer shows it: `"UTF-8"`, `"Windows-1255"`. `"Hex"` for the hex view.
    fn encoding(&self) -> Arc<str>;

    /// What this holds in memory now, for the cache's accounting. Quick.
    ///
    /// **With** what its source keeps, unlike every other document: it may read from another one than it was opened
    /// from, an unpacked file for example.
    fn byte_len(&self) -> usize;
}

/// What [`TextDoc::reopen_as`] takes, for the menu in the footer.
pub const ENCODINGS: &[&str] = &[
    "UTF-8",
    "UTF-16LE",
    "UTF-16BE",
    "windows-1255",
    "ISO-8859-8",
    "IBM862",
    "windows-1252",
    "windows-1250",
    "windows-1251",
    "windows-1253",
    "windows-1254",
    "windows-1256",
    "Shift_JIS",
    "EUC-KR",
    "GBK",
    "Big5",
];

/// One line of a [`TextDoc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLine {
    /// The text without its line ending, cut at the display limit.
    pub text: Arc<str>,
    /// Coloured stretches, in order, as byte ranges of `text`. Empty until colouring has reached this line.
    pub spans: Arc<[(Range<u32>, Tone)]>,
    /// The line reads right to left: its first strong letter is Hebrew or Arabic.
    pub rtl: bool,
    /// The line was longer than what `text` holds.
    pub cut: bool,
}

/// What a stretch of code is, for colouring. The UI maps these to theme colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum Tone {
    Plain,
    Comment,
    Keyword,
    String,
    Number,
    Type,
    Function,
    Constant,
    Punctuation,
    Tag,
    Attribute,
    Added,
    Removed,
    /// The offset column of the hex view.
    Offset,
}

/// A piece of a flowed document: Markdown and DOCX.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Block {
    /// A heading of level 1 to 6.
    Heading(u8, Rich),
    /// A paragraph.
    Paragraph(Rich),
    /// One item of a list, `depth` levels in.
    ListItem {
        /// 0 for the outermost list.
        depth: u8,
        /// What stands before it.
        marker: Marker,
        /// The item's text.
        text: Rich,
    },
    /// A further paragraph, picture or block of code that belongs to a list item, `depth` levels in.
    InItem {
        /// The depth of the item it belongs to.
        depth: u8,
        /// The block.
        block: Box<Block>,
    },
    /// Quoted paragraphs.
    Quote(Vec<Block>),
    /// A block of code, with its language if the document names one.
    Code(Option<Arc<str>>, Arc<str>),
    /// A simple grid, row by row. The first `header_rows` rows are headers.
    Table {
        /// The cells.
        rows: Vec<Vec<Rich>>,
        /// How many rows at the top are headers.
        header_rows: u8,
        /// The first column is the rightmost one.
        rtl: bool,
    },
    /// A piece of a block that is too long to be drawn in one go. The pieces stand in order, right after each other.
    Part {
        /// What is in this piece: a block of the same kind. Where a text goes on in the next piece, its last sign may be
        /// the line break or the space at which it was taken apart.
        block: Box<Block>,
        /// The block begins here.
        first: bool,
        /// The block ends here.
        last: bool,
        /// What the columns of a table need, the same in all of its pieces: see [`columns`].
        columns: Option<Arc<[Column]>>,
    },
    /// The table before this one has more rows than are kept: say "First 100,000 rows".
    FirstRows(u64),
    /// A picture in the flow.
    Picture {
        /// Its pixels.
        bitmap: Arc<Bitmap>,
        /// The size in points at which the document shows it.
        size: (f32, f32),
        /// What the document says the picture shows. May be empty.
        alt: Arc<str>,
    },
    /// Room for a picture that is still being decoded. The next list of blocks has it.
    PictureSpace((f32, f32)),
    /// A picture in a file of its own, next to the document: Markdown.
    ///
    /// The path uses `/`, is relative to the document's folder and does not leave it. The provider never opens it;
    /// whoever shows the block may send it through the pipeline like any picture, or show the text.
    PictureFile {
        /// The path.
        path: Arc<str>,
        /// What the document says the picture shows. May be empty.
        alt: Arc<str>,
    },
    /// A picture that is not shown, with the reason as text: remote, missing, unsupported.
    PictureMissing(Arc<str>),
    /// A horizontal line.
    Rule,
    /// A page ended here.
    PageBreak,
}

impl Block {
    /// What this holds in memory, with everything inside it.
    pub fn byte_len(&self) -> usize {
        let text = |text: &Rich| text.text.len() + size_of_val(&*text.runs);
        let inside = match self {
            Self::Heading(_, rich) | Self::Paragraph(rich) => text(rich),
            Self::ListItem { text: rich, .. } => text(rich),
            Self::InItem { block, .. } => block.byte_len(),
            Self::Quote(blocks) => blocks.iter().map(Self::byte_len).sum(),
            Self::Code(_, code) => code.len(),
            Self::Table { rows, .. } => rows
                .iter()
                .flatten()
                .map(|cell| size_of::<Rich>() + text(cell))
                .sum(),
            Self::Part { block, columns, .. } => {
                let columns = columns.iter().flat_map(|columns| columns.iter());
                block.byte_len()
                    + columns
                        .map(|column| size_of::<Column>() + column.byte_len())
                        .sum::<usize>()
            }
            Self::Picture { bitmap, alt, .. } => bitmap.byte_len() + alt.len(),
            Self::PictureFile { path, alt } => path.len() + alt.len(),
            Self::PictureMissing(reason) => reason.len(),
            Self::PictureSpace(_) | Self::FirstRows(_) | Self::Rule | Self::PageBreak => 0,
        };
        size_of::<Self>() + inside
    }
}

/// What stands before a list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Marker {
    /// A bullet.
    Bullet,
    /// A number or letter as the document counts it: `"3."`, `"b)"`.
    Number(Arc<str>),
    /// A task-list box, ticked or not.
    Task(bool),
}

/// Text with formatting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rich {
    /// The text.
    pub text: String,
    /// Formatted stretches as byte ranges of `text`, in order, not overlapping.
    pub runs: Vec<(Range<u32>, RunStyle)>,
    /// The paragraph reads right to left.
    pub rtl: bool,
    /// How the paragraph is aligned.
    pub align: Align,
}

/// How a stretch of [`Rich`] text looks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Inline code.
    pub code: bool,
    /// Raised or lowered: 1 superscript, -1 subscript.
    pub shift: i8,
    /// Red, green, blue, when the document sets a colour that is not its default text colour.
    pub color: Option<[u8; 3]>,
    /// Where a link leads. Shown, and opened only with Ctrl+click; never fetched.
    pub link: Option<Arc<str>>,
}

/// Paragraph alignment. `Start` is left for left-to-right text and right for right-to-left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Justify,
}

/// Rows and columns: CSV and spreadsheets.
pub trait TableDoc: Send + Sync {
    /// The sheets, in the file's order. One for CSV. Quick.
    fn sheets(&self) -> Arc<[Sheet]>;

    /// The rows of `range` in a sheet, or `None` if not all of them are in memory. Quick.
    fn rows(&self, sheet: usize, range: Range<u64>) -> Option<Arc<[TableRow]>>;

    /// How wide each column has to be for the rows of `range` and those that were read together with them, in the unit
    /// of [`Sheet::widths`]. `None` if not all of them are in memory. Quick.
    fn widths(&self, sheet: usize, range: Range<u64>) -> Option<Vec<u16>>;

    /// Loads `range` of a sheet, as far as it exists. Blocks.
    fn fetch(&self, sheet: usize, range: Range<u64>, cancel: &Cancel) -> Result<(), Fail>;

    /// Finds the end of a sheet, so that the scrollbar is right: run it once the first rows are on screen. Blocks.
    ///
    /// Calls `grown` from time to time, when [`sheets`](Self::sheets) has more rows than before. Rows found this way are
    /// not necessarily in memory: `fetch` them when they are to be shown.
    fn read_to_end(
        &self,
        sheet: usize,
        cancel: &Cancel,
        grown: &mut dyn FnMut(),
    ) -> Result<(), Fail>;

    /// What this holds in memory now, without what its source keeps: see
    /// [`PagedDoc::byte_len`](crate::api::PagedDoc::byte_len). Quick.
    fn byte_len(&self) -> usize;
}

/// One sheet of a [`TableDoc`], as far as it is known.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    /// Its name on the tab.
    pub name: Arc<str>,
    /// Rows found so far.
    pub rows: u64,
    /// Columns found so far.
    pub columns: u32,
    /// Whether `rows` is final. False while a large sheet is still being read.
    pub complete: bool,
    /// The highest number that the column with the numbers of the rows needs room for: the last row's, as far as the file
    /// can be believed about it, or as its size says. It never gets less, and more only when the sheet is `complete`; until
    /// then a row on the screen can have a higher one.
    pub highest: u64,
    /// Reading stopped at a limit, of rows or of memory: say "First 100,000 rows", with the number in `rows`.
    pub capped: bool,
    /// A width for each column, in characters: what the widest cell of the first rows needs. Rows further down can need
    /// more: see [`TableDoc::widths`].
    pub widths: Arc<[u16]>,
    /// What lies over its cells and is not in here.
    pub left_out: LeftOut,
    /// Excel's "Sheet Right-to-Left": column A is at the right, and so are the numbers of the rows. Known for XLSX files
    /// only.
    pub right_to_left: bool,
}

/// What is on a sheet besides its cells: say that it is not shown. Known for XLSX files only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Also those on a sheet of their own, which is not in the list of sheets.
    pub charts: bool,
    /// Photos, logos.
    pub pictures: bool,
}

/// One row of a table.
pub type TableRow = Arc<[Cell]>;

/// One cell, already formatted as the file's number formats say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    /// What to show.
    pub text: Arc<str>,
    /// Numbers and dates align to the end, text to the start.
    pub numeric: bool,
}

/// Folders and files as a tree: the inside of an archive, or a folder.
///
/// Held in memory whole; listings too long for that are cut, and [`TreeDoc::summary`] says so.
pub trait TreeDoc: Send + Sync {
    /// Totals, and whether the listing is complete. Quick.
    fn summary(&self) -> TreeSummary;

    /// What is directly inside a folder, folders first; `None` asks for the top. Quick.
    fn children(&self, parent: Option<u32>) -> Arc<[TreeNode]>;

    /// What this holds in memory now, without what its source keeps: see
    /// [`PagedDoc::byte_len`](crate::api::PagedDoc::byte_len). Quick.
    fn byte_len(&self) -> usize;
}

/// Totals of a [`TreeDoc`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeSummary {
    /// Files in all folders.
    pub files: u64,
    /// Folders in all folders.
    pub folders: u64,
    /// The files' sizes added up.
    pub size: u64,
    /// The same as stored in the archive, where that means something.
    pub packed: Option<u64>,
    /// Still being listed: ask again after the next notification.
    pub complete: bool,
    /// There is more than these numbers say, because counting stopped early. Items that are counted without being
    /// listed are no reason for it.
    pub cut: bool,
    /// The folders were not looked into, so `size` is without what is in them: a folder on a network drive.
    pub shallow: bool,
    /// Entries need a password to read, though their names were listed.
    pub encrypted: bool,
    /// Several entries of the archive have the same path, and only one of them is listed. So a path doesn't say which
    /// entry is meant.
    pub same_paths: bool,
}

/// One item of a [`TreeDoc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeNode {
    /// Identifies the item in its document, for [`TreeDoc::children`].
    pub id: u32,
    /// Its name, without the path.
    pub name: Arc<str>,
    /// Whether it is a folder.
    pub folder: bool,
    /// Its size; for a folder, of everything in it.
    pub size: u64,
    /// The archive doesn't say how large it is, and `size` is 0. Don't show that one.
    pub size_unknown: bool,
    /// The size as stored, where the archive says.
    pub packed: Option<u64>,
    /// When it was last changed, or [`Time::UNKNOWN`].
    pub modified: Time,
    /// How many items are directly inside.
    pub children: u32,
}

/// Facts about a file, shown when there is nothing to draw or as the reason why not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InfoCard {
    /// A large picture for the top: a big icon, a video's poster, a font sample. The UI uses the file's icon without.
    pub picture: Option<Arc<Bitmap>>,
    /// A line under the name: `"PDF Document"`, `"Application extension"`.
    pub kind: Option<Arc<str>>,
    /// Labelled facts, in order: `("Version", "10.0.26100.1")`.
    pub facts: Vec<(Arc<str>, Arc<str>)>,
    /// Why the content is not shown, if that is why this is a card.
    pub reason: Option<CardReason>,
    /// What the person can do from here.
    pub actions: Vec<CardAction>,
}

/// Why a card stands where a preview would. The UI has the words for each (ux-spec.md).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CardReason {
    /// There is no preview for this kind of file.
    NoPreview,
    /// A password is needed. With `true`: the one given was wrong.
    NeedsPassword(bool),
    /// The file is damaged.
    Damaged,
    /// The file is too large to load unasked: its size.
    TooLarge(u64),
    /// The file is in the cloud and would be downloaded: its size.
    NotOnThisDevice(u64),
    /// Windows has no codec for it: the codec's name, as the Store lists it.
    MissingCodec(Arc<str>),
    /// Previewing took too long and was given up.
    TookTooLong,
    /// A safety rule refused: the rule's name.
    Blocked(Arc<str>),
    /// Reading failed.
    ReadFailed(Unreadable),
    /// The file has no content: 0 bytes.
    Empty,
    /// It is called an MP3, and has no sound in it.
    NoSound,
}

/// Why a file can't be read, as far as it helps a person. There is no text in it: what the system and the backends say goes
/// to the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unreadable {
    /// It isn't there any more, or not in this version.
    Gone,
    /// This person may not read it.
    NoPermission,
    /// Another program has it open and doesn't share it.
    InUse,
    /// The server or the drive doesn't answer.
    OutOfReach,
    /// The archive around it wants a password. The list asks for it, not the preview.
    LockedArchive,
    /// It is in cold storage and has to be restored first.
    Archived,
    /// Anything else.
    Other,
}

/// Something a card offers. The UI shows a button and asks the pipeline again with the matching option.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum CardAction {
    ShowAsText,
    ShowAsHex,
    /// Load although it is large or has to be downloaded.
    LoadAnyway,
    EnterPassword,
    /// Let the program registered with Windows for this type draw it (a shell preview handler).
    UseWindowsPreview,
}

/// A page for the WebView2 host. The provider only decides that it is one; drawing is the UI's.
#[derive(Clone)]
pub struct WebDoc {
    /// The file. The UI hands it to the browser, which never opens a file itself. Loading it again, after it has
    /// changed, gives another `Arc`.
    pub bytes: Arc<[u8]>,
    /// The page's source with its first lines loaded, for as long as there is no browser to show the page.
    pub source: Arc<dyn TextDoc>,
}

impl std::fmt::Debug for WebDoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WebDoc({} bytes)", self.bytes.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_count_what_is_inside_them() {
        let picture = || Block::Picture {
            bitmap: Arc::new(Bitmap::from_bgra(100, 100, vec![0; 40_000]).unwrap()),
            size: (10.0, 10.0),
            alt: "".into(),
        };
        assert!(picture().byte_len() >= 40_000);
        let nested = Block::Quote(vec![Block::InItem {
            depth: 0,
            block: Box::new(picture()),
        }]);
        assert!(nested.byte_len() >= 40_000);
        assert!(Block::Rule.byte_len() < 1000);
    }
}
