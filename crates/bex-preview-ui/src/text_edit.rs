//! A text file that is being edited in the place of its preview.
//!
//! Nothing of this exists until the pencil is pressed. Then the file is read once more, all of it and without guessing, and
//! the text goes into a [`TextArea`]. It has no colours: finding them anew behind every letter takes longer than a frame, and
//! ones that come late would flicker under the caret.

use std::{
    fs::{self, Metadata},
    hash::{DefaultHasher, Hash as _, Hasher as _},
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use bex_core::{
    error::{Error, ErrorKind, Reason, Result},
    path::LocalPath,
};
use bex_preview::{
    docs::csv::row_starts,
    text::{LARGEST_EDITED, Spelling},
};
use bex_ui::{TextArea, TextAreaEvent, TextDocument};
use bex_workbench::SelectedItem;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Subscription, Window,
};

use crate::{
    forms::{Problem, apart, sentence, used_by},
    previews::Previews,
    words,
};

/// Opening takes this long before anything says that it does.
const SLOW: Duration = Duration::from_millis(200);

/// Prose of up to this size is broken at the edge, as in the preview: lines, and bytes.
const MOST_WRAPPED: (usize, usize) = (2_000, 256 * 1024);

/// A file that was replaced by one larger than this is another one, and is not read to find that out.
const LARGEST_COMPARED: u64 = 16 << 20;

/// A place in the text that is at the top: a line, a byte of it, and how much of its row is above the edge.
pub(crate) type Top = (u64, usize, f64);

/// What a preview has at its top, so that the editor can begin there, and the preview go on there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AtTop {
    /// A place in the same text. `None` at its start.
    Text(Option<Top>),
    /// A row of a table, the head counted too, and how much of it is above the edge: 7.5 is the middle of the eighth.
    /// `f64::MAX` at the end.
    Row { row: f64, tabs: bool },
    /// The first letters of a paragraph as [`letters`] has them, and how many paragraphs before it have them as well. Such a
    /// preview stays where it is when the editor goes.
    Words { words: String, before: usize },
}

impl AtTop {
    /// The place in the whole text of the file.
    fn find(&self, document: &TextDocument) -> Option<Top> {
        match self {
            Self::Text(top) => *top,
            Self::Row { row, tabs } => {
                let starts = row_starts(document.text(), *tabs);
                let (at, above) = (row.floor() as usize, row.fract());
                let start = starts.get(at).or(starts.last())?;
                Some((document.line_of(*start) as u64, 0, above))
            }
            Self::Words { words, before } => {
                let lines = document.text().split(['\n', '\r']);
                let mut offset = 0;
                let mut with = lines.filter_map(|line| {
                    let start = offset;
                    offset += line.len() + 1;
                    letters(line).contains(words.as_str()).then_some(start)
                });
                let start = with.nth(*before)?;
                Some((document.line_of(start) as u64, 0, 0.))
            }
        }
    }

    /// The same for the preview that comes back, after the editor was scrolled to `top`.
    fn after(&self, top: Top, at_end: bool, document: &TextDocument) -> Self {
        match self {
            Self::Text(_) => Self::Text(Some(top)),
            Self::Row { tabs, .. } if at_end => Self::Row {
                row: f64::MAX,
                tabs: *tabs,
            },
            Self::Row { tabs, .. } => {
                let (line, _, above) = top;
                let starts = row_starts(document.text(), *tabs);
                let is_before = |start: &usize| document.line_of(*start) as u64 <= line;
                let row = starts.partition_point(is_before).saturating_sub(1);
                Self::Row {
                    row: row as f64 + above,
                    tabs: *tabs,
                }
            }
            Self::Words { .. } => self.clone(),
        }
    }
}

/// A text without its spaces and signs. In the source of a Markdown file there are more of those than in what is shown.
pub(crate) fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Tells whether a file says what it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Print {
    length: u64,
    content: u64,
}

impl Print {
    fn of(bytes: &[u8]) -> Self {
        let mut content = DefaultHasher::new();
        bytes.hash(&mut content);
        Self {
            length: bytes.len() as u64,
            content: content.finish(),
        }
    }

    /// Of the file as it is now. Blocks.
    fn read(path: &Path, about: &Metadata) -> Result<Self> {
        if about.len() > LARGEST_COMPARED {
            let mut content = DefaultHasher::new();
            about.modified().ok().hash(&mut content);
            return Ok(Self {
                length: about.len(),
                content: content.finish(),
            });
        }
        Ok(Self::of(&fs::read(path)?))
    }
}

/// A file as it was opened.
struct Opened {
    document: TextDocument,
    /// Where the preview was.
    begins: Option<Top>,
    spelling: Spelling,
    print: Print,
}

/// What the previews do about it.
pub(crate) enum TextEvent {
    /// The file was written. Its size and date, if they could be read.
    Saved(Option<Metadata>),
    /// It was not saved.
    Failed,
    /// It was not saved because it is another one than was opened. What it is now.
    Changed(Print),
}

pub(crate) struct TextForm {
    pub item: SelectedItem,
    path: PathBuf,
    /// Where the preview was.
    begins: AtTop,
    /// `None` while the file is being read, and when that has failed.
    pub area: Option<Entity<TextArea>>,
    pub opening: bool,
    /// It takes so long that the person is told.
    pub slow: bool,
    /// How the file is written, and what was in it when it was opened or seen last.
    file: Option<(Spelling, Print)>,
    pub saving: bool,
    pub problem: Option<Problem>,
    /// Stops for the keyboard: Save and Cancel.
    pub stops: [FocusHandle; 2],
    _heard: Option<Subscription>,
}

impl EventEmitter<TextEvent> for TextForm {}

impl TextForm {
    /// Begins to read the file. The preview is there until that is done.
    pub fn new(
        item: SelectedItem,
        path: PathBuf,
        begins: AtTop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read = {
            let (path, begins) = (path.clone(), begins.clone());
            apart(move || open(&path, &begins))
        };
        cx.spawn_in(window, async move |this, cx| {
            let opened = read.await;
            this.update_in(cx, |form, window, cx| form.take(opened.ok(), window, cx))
                .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            this.update(cx, |form, cx| {
                if form.opening {
                    form.slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        Self {
            item,
            path,
            begins,
            area: None,
            opening: true,
            slow: false,
            file: None,
            saving: false,
            problem: None,
            stops: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
            _heard: None,
        }
    }

    fn take(
        &mut self,
        opened: Option<std::result::Result<Opened, Refusal>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.opening = false;
        let name = self.item.entry.name.display().to_string();
        let opened = match opened.unwrap_or(Err(Refusal::NoText)) {
            Ok(opened) => opened,
            Err(refusal) => {
                let says = match refusal {
                    Refusal::NoText => {
                        format!("“{name}” has letters that Bex can't be sure to save as they are.")
                    }
                    Refusal::TooLong => format!("“{name}” is too long to be edited here."),
                    Refusal::Error(error) => {
                        log::warn!("the text can't be edited: {error}");
                        sentence(&error, &name, &self.item.location, &[])
                            .unwrap_or_else(|| format!("“{name}” could not be read."))
                    }
                };
                self.problem = Some(Problem::new(says));
                cx.notify();
                return;
            }
        };
        let document = opened.document;
        let wraps = words::is_prose(&self.item.entry)
            && document.lines() <= MOST_WRAPPED.0
            && document.text().len() <= MOST_WRAPPED.1;
        let area = cx.new(|cx| {
            let mut area = TextArea::new("textedit.text", "Text", document, wraps, window, cx);
            let (line, byte, above) = opened.begins.unwrap_or_default();
            area.begin_at(line as usize, byte, above);
            area
        });
        self._heard = Some(cx.subscribe(&area, |form: &mut Self, _, event, cx| {
            if *event == TextAreaEvent::TooLong {
                let says = "This is too much text to paste here.";
                form.problem = Some(Problem::new(says.to_owned()));
            }
            cx.notify();
        }));
        window.focus(&gpui::Focusable::focus_handle(&area, cx), cx);
        self.area = Some(area);
        self.file = Some((opened.spelling, opened.print));
        cx.notify();
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        let area = self.area.as_ref();
        area.is_some_and(|area| area.read(cx).is_changed())
    }

    pub fn can_save(&self, cx: &App) -> bool {
        !self.saving && self.is_dirty(cx)
    }

    /// What is at the top now, for the preview that comes back.
    pub fn at_top(&self, cx: &mut App) -> AtTop {
        let Some(area) = &self.area else {
            return self.begins.clone();
        };
        area.update(cx, |area, _| {
            let ((line, byte, above), at_end) = (area.top(), area.is_at_end());
            let top = (line as u64, byte, above);
            self.begins.after(top, at_end, area.document())
        })
    }

    /// From now on the file may say this, and is overwritten.
    pub fn accept(&mut self, now: Print) {
        if let Some((_, print)) = &mut self.file {
            *print = now;
        }
    }

    /// Writes the text into the file, unless that is another one by now.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let (Some(area), Some((spelling, print))) = (self.area.clone(), self.file) else {
            return;
        };
        if self.saving {
            return;
        }
        (self.saving, self.problem) = (true, None);
        let text = area.update(cx, |area, cx| {
            area.set_read_only(true, cx);
            area.text().to_owned()
        });
        let (path, place) = (self.path.clone(), self.item.location.clone());
        let name = self.item.entry.name.display().to_string();
        let ops = Previews::environment(cx).services.fast_ops.clone();
        let failed = format!("“{name}” could not be saved.");
        let stored = apart({
            let failed = failed.clone();
            move || {
                store(&path, &spelling.write(&text), print).map_err(|error| {
                    log::warn!("the text was not saved: {error}");
                    let programs = used_by(&error, &place, &*ops);
                    let says = sentence(&error, &name, &place, &programs);
                    Problem::with_programs(says.unwrap_or(failed), programs)
                })
            }
        });
        cx.spawn(async move |this, cx| {
            let stored = stored.await.unwrap_or_else(|_| Err(Problem::new(failed)));
            this.update(cx, |form, cx| {
                form.saving = false;
                area.update(cx, |area, cx| area.set_read_only(false, cx));
                cx.emit(match stored {
                    Ok(Stored::Yes(about)) => TextEvent::Saved(about),
                    Ok(Stored::Changed(now)) => TextEvent::Changed(now),
                    Err(problem) => {
                        form.problem = Some(problem);
                        TextEvent::Failed
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

/// Why a file is not edited.
enum Refusal {
    /// Its text would not be the same again, or there is none.
    NoText,
    TooLong,
    Error(Error),
}

impl From<std::io::Error> for Refusal {
    fn from(error: std::io::Error) -> Self {
        Self::Error(error.into())
    }
}

fn open(path: &Path, begins: &AtTop) -> std::result::Result<Opened, Refusal> {
    if fs::metadata(path)?.len() > LARGEST_EDITED {
        return Err(Refusal::TooLong);
    }
    let bytes = fs::read(path)?;
    let print = Print::of(&bytes);
    let (text, spelling) = Spelling::read(bytes).ok_or(Refusal::NoText)?;
    let document = TextDocument::new(text);
    Ok(Opened {
        begins: begins.find(&document),
        document,
        spelling,
        print,
    })
}

enum Stored {
    Yes(Option<Metadata>),
    /// Somebody else has changed it, and nothing was written.
    Changed(Print),
}

/// Puts these bytes into a file that still is what `before` says. It stays the same file to everybody else, and there is no
/// moment at which it has only a part of them.
fn store(path: &Path, bytes: &[u8], before: Print) -> Result<Stored> {
    // A link would be replaced by the new file, and the file it leads to would stay as it is.
    let real;
    let path = match fs::symlink_metadata(path)?.file_type().is_symlink() {
        true => {
            real = fs::canonicalize(path)?;
            &real
        }
        false => path,
    };
    let about = fs::metadata(path)?;
    if !about.is_file() {
        return Err(Error::unsupported());
    }
    if about.permissions().readonly() {
        return Err(Error::because(Reason::ReadOnly));
    }
    let now = Print::read(path, &about)?;
    if now != before {
        return Ok(Stored::Changed(now));
    }
    // The folder alone decides who may put a new file in the place of this one, also for a file that nobody may write to.
    if let Err(error) = fs::File::options().write(true).open(path)
        && error.kind() == std::io::ErrorKind::PermissionDenied
    {
        return Err(error.into());
    }
    let to = LocalPath::from_path(&std::path::absolute(path)?).ok_or_else(Error::unsupported)?;
    let mut sink = bex_platform::rewrite(&to, bytes.len() as u64)?;
    sink.write_all(bytes)?;
    // Somebody wrote into it since it was read a moment ago.
    let last = fs::metadata(path)?;
    if last.len() != about.len() || last.modified().ok() != about.modified().ok() {
        return Err(ErrorKind::Changed.into());
    }
    sink.commit()?;
    Ok(Stored::Yes(fs::metadata(path).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(opened: std::result::Result<Opened, Refusal>) -> &'static str {
        match opened {
            Ok(_) => "no",
            Err(Refusal::NoText) => "no text",
            Err(Refusal::TooLong) => "too long",
            Err(Refusal::Error(_)) => "error",
        }
    }

    fn open(path: &Path) -> std::result::Result<Opened, Refusal> {
        super::open(path, &AtTop::Text(None))
    }

    #[test]
    fn a_row_of_a_table_is_found_in_the_text_and_back() {
        let text = "a,b\r\n1,\"two\nlines\"\r\n3,4\r\n5,6\r\n";
        let document = TextDocument::new(text.into());
        let at = |row| AtTop::Row { row, tabs: false };
        let line = |row| at(row).find(&document);
        assert_eq!(line(0.), Some((0, 0, 0.)));
        assert_eq!(line(2.5), Some((3, 0, 0.5)));
        assert_eq!(line(3.), Some((4, 0, 0.)));
        assert_eq!(line(99.), Some((4, 0, 0.)), "it is shorter now");
        let row = |line| at(0.).after((line, 0, 0.5), false, &document);
        assert_eq!([row(0), row(3), row(4)], [at(0.5), at(2.5), at(3.5)]);
        assert_eq!(row(2), at(1.5), "in the middle of a row");
        let end = at(0.).after((3, 0, 0.), true, &document);
        assert_eq!(end, at(f64::MAX));
    }

    #[test]
    fn a_paragraph_is_found_by_its_first_words() {
        let text = "# One\r\n\r\n- [Two](#two)\r\n\r\n## Two\r\n\r\nA **bold** word, `and` more\r\n\r\nשלום *לכם*\r\n";
        let document = TextDocument::new(text.into());
        let line = |words: &str, before| {
            let words = letters(words);
            let found = AtTop::Words { words, before }.find(&document);
            found.map(|(line, ..)| line)
        };
        assert_eq!(line("One", 0), Some(0));
        assert_eq!([line("Two", 0), line("Two", 1)], [Some(2), Some(4)]);
        assert_eq!(line("A bold word, and", 0), Some(6));
        assert_eq!(line("שלום לכם", 0), Some(8));
        assert_eq!(line("Three", 0), None);
    }

    #[test]
    fn a_file_is_written_as_it_was_except_for_the_change() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt");
        fs::write(&path, b"\xEF\xBB\xBFone\r\ntwo\nthree").unwrap();
        let opened = open(&path).ok().expect("a text");
        let text = opened.document.text().replace("two", "2");
        let stored = store(&path, &opened.spelling.write(&text), opened.print).unwrap();
        assert!(matches!(stored, Stored::Yes(Some(about)) if about.len() == 15));
        assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFone\r\n2\nthree");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_somebody_else_has_changed_is_not_overwritten_unasked() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt");
        fs::write(&path, "mine").unwrap();
        let opened = open(&path).ok().expect("a text");
        fs::write(&path, "them").unwrap();
        let Ok(Stored::Changed(now)) = store(&path, b"new", opened.print) else {
            panic!("nobody was asked");
        };
        assert_eq!(fs::read(&path).unwrap(), b"them");
        // And once more, after the question.
        fs::write(&path, "more").unwrap();
        assert!(matches!(
            store(&path, b"new", now),
            Ok(Stored::Changed(again)) if again != now
        ));
        let now = Print::of(b"more");
        assert!(matches!(store(&path, b"new", now), Ok(Stored::Yes(_))));
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn what_can_not_be_edited_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt");
        assert_eq!(refused(open(&path)), "error");
        fs::write(&path, b"caf\xE9").unwrap();
        assert_eq!(refused(open(&path)), "no text");
        let most = LARGEST_EDITED as usize;
        fs::write(&path, vec![b'a'; most]).unwrap();
        assert_eq!(refused(open(&path)), "no");
        fs::write(&path, vec![b'a'; most + 1]).unwrap();
        assert_eq!(refused(open(&path)), "too long");
    }
}
