//! The form in which the tags of an MP3 are changed.

use std::{path::PathBuf, sync::Arc, time::Duration};

use bex_core::{
    Location,
    error::{Error, ErrorKind, Reason},
};
use bex_platform::{Pasted, Program};
use bex_preview::{Cancel, audio, player::Player};
use bex_tags::Tags;
use bex_ui::{BoundsProbe, TextField};
use bex_workbench::SelectedItem;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _, Pixels,
    ScrollHandle, SharedString, Subscription, Window, px,
};

use crate::{
    previews::{Pic, Previews},
    sounds::Art,
};

/// How long saving waits for the player to let go of the file. A server that doesn't answer is not waited for longer:
/// saving there fails by itself.
const LET_GO: Duration = Duration::from_secs(3);
/// `bex_tags::write` takes no larger one.
const LARGEST_PICTURE: u64 = 16 << 20;
const UNREADABLE: &str = "The picture can't be read.";
const TOO_LARGE: &str = "The picture is larger than 16 MB.";
/// From here on other players may take a while to open the file.
const LARGE_PICTURE: u64 = 2 << 20;
/// The largest side of the chosen picture in memory. It is shown at 96 px.
const THUMB: u16 = 288;

/// A field of the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Track,
    Disc,
    Year,
    Genre,
    Composer,
    Comment,
}

impl Part {
    pub const ALL: [Self; 10] = [
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::AlbumArtist,
        Self::Track,
        Self::Disc,
        Self::Year,
        Self::Genre,
        Self::Composer,
        Self::Comment,
    ];

    /// The automation id, and the name for screen readers.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Title => ("tags.title", "Title"),
            Self::Artist => ("tags.artist", "Artist"),
            Self::Album => ("tags.album", "Album"),
            Self::AlbumArtist => ("tags.album_artist", "Album artist"),
            Self::Track => ("tags.track", "Track"),
            Self::Disc => ("tags.disc", "Disc"),
            Self::Year => ("tags.year", "Year"),
            Self::Genre => ("tags.genre", "Genre"),
            Self::Composer => ("tags.composer", "Composer"),
            Self::Comment => ("tags.comment", "Comment"),
        }
    }

    pub fn name(self) -> &'static str {
        self.names().1
    }

    /// The same for one of several fields, counted from 0: "Artist 2".
    fn names_at(self, at: usize) -> (SharedString, SharedString) {
        let (id, name) = self.names();
        match at {
            0 => (id.into(), name.into()),
            _ => (
                format!("{id}:{at}").into(),
                format!("{name} {}", at + 1).into(),
            ),
        }
    }

    /// Whether there can be more than one of it.
    pub fn is_list(self) -> bool {
        matches!(self, Self::Artist | Self::AlbumArtist)
    }

    /// What its fields say, at least one.
    fn of(self, tags: &Tags) -> Vec<String> {
        let text = |text: &Option<String>| text.clone().unwrap_or_default();
        let number = |number: Option<u32>, total: Option<u32>| match (number, total) {
            (Some(number), Some(total)) => format!("{number}/{total}"),
            (Some(number), None) => number.to_string(),
            (None, _) => String::new(),
        };
        let names = |names: &[String]| match names {
            [] => vec![String::new()],
            names => names.to_vec(),
        };
        vec![match self {
            Self::Title => text(&tags.title),
            Self::Artist => return names(&tags.artists),
            Self::Album => text(&tags.album),
            Self::AlbumArtist => return names(&tags.album_artists),
            Self::Track => number(tags.track, tags.track_total),
            Self::Disc => number(tags.disc, tags.disc_total),
            Self::Year => text(&tags.year),
            Self::Genre => text(&tags.genre),
            Self::Composer => text(&tags.composer),
            Self::Comment => text(&tags.comment),
        }]
    }

    fn put(self, texts: &[SharedString], tags: &mut Tags) {
        let trimmed = texts.first().map(|text| text.trim()).unwrap_or_default();
        let text = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        let names = || filled(texts).into_iter().map(str::to_owned).collect();
        let (number, total) = numbers(trimmed).unzip();
        let total = total.flatten();
        match self {
            Self::Title => tags.title = text,
            Self::Artist => tags.artists = names(),
            Self::Album => tags.album = text,
            Self::AlbumArtist => tags.album_artists = names(),
            Self::Track => (tags.track, tags.track_total) = (number, total),
            Self::Disc => (tags.disc, tags.disc_total) = (number, total),
            Self::Year => tags.year = text,
            Self::Genre => tags.genre = text,
            Self::Composer => tags.composer = text,
            Self::Comment => tags.comment = text,
        }
    }

    /// What is wrong with a text.
    fn problem(self, text: &str) -> Option<&'static str> {
        let text = text.trim();
        match self {
            _ if text.is_empty() => None,
            Self::Track if numbers(text).is_none() => {
                Some("Track takes a number, or a number and the total, like 3/12.")
            }
            Self::Disc if numbers(text).is_none() => {
                Some("Disc takes a number, or a number and the total, like 1/2.")
            }
            Self::Year if text.len() != 4 || !text.bytes().all(|b| b.is_ascii_digit()) => {
                Some("Year takes four digits.")
            }
            _ => None,
        }
    }
}

/// "3", or "3/12". Spaces around the slash are no mistake.
fn numbers(text: &str) -> Option<(u32, Option<u32>)> {
    let number = |text: &str| {
        let text = text.trim();
        let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        let number = text.parse().ok().filter(|_| is_number);
        number.filter(|number| *number <= 9_999)
    };
    Some(match text.split_once('/') {
        Some((first, second)) => (number(first)?, Some(number(second)?)),
        None => (number(text)?, None),
    })
}

/// The names that are written: without empty fields, and each once.
fn filled(texts: &[SharedString]) -> Vec<&str> {
    let mut names = Vec::new();
    for name in texts.iter().map(|text| text.trim()) {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The genres that are offered, no more than a menu shows at once. Anything else can be typed.
pub(crate) const GENRES: [&str; 16] = [
    "Alternative",
    "Audiobook",
    "Blues",
    "Classical",
    "Country",
    "Electronic",
    "Folk",
    "Hip-Hop",
    "Jazz",
    "Metal",
    "Pop",
    "Podcast",
    "R&B",
    "Reggae",
    "Rock",
    "Soundtrack",
];

/// What becomes of the picture.
#[derive(Clone)]
pub(crate) enum Cover {
    Keep,
    Remove,
    New {
        file: Arc<[u8]>,
        picture: Pic,
        size: (u32, u32),
        /// Its colour.
        tint: Option<[u8; 3]>,
    },
}

/// One of the fields of a part.
pub(crate) struct Row {
    /// Stays the same while others come and go.
    pub number: usize,
    pub input: Entity<TextField>,
    pub at: BoundsProbe,
    /// The button that takes it away.
    pub remove: FocusHandle,
    _follow: [Subscription; 2],
}

struct Field {
    part: Part,
    /// One, or one for each artist.
    rows: Vec<Row>,
    /// What they said at first, as the fields show it.
    before: Vec<SharedString>,
    /// The button for another artist.
    add: FocusHandle,
}

/// What Backspace has done since it was pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Backspace {
    #[default]
    Up,
    /// It takes away letters. Once there are none left it goes no further until it is pressed again.
    Letters,
    /// It took away a field, and is not meant for the one before.
    Field,
}

/// Why it could not be saved.
#[derive(Clone)]
pub(crate) struct Problem {
    pub says: SharedString,
    /// Programs that have the file open and can be asked to close.
    pub programs: Vec<Program>,
}

/// What was saved: the tags of the file now, with its size and date.
pub(crate) struct Written {
    pub tags: Tags,
    pub about: Option<std::fs::Metadata>,
    pub cover: Cover,
}

/// What the previews do about a form.
pub(crate) enum FormEvent {
    Saved(Box<Written>),
    /// It was not saved.
    Failed,
}

pub(crate) struct TagForm {
    pub item: SelectedItem,
    path: PathBuf,
    fields: Vec<Field>,
    pub had_cover: bool,
    pub cover: Cover,
    pub saving: bool,
    /// A picture is being read.
    pub reading: bool,
    pub problem: Option<Problem>,
    pub scroll: ScrollHandle,
    /// The field that had the keyboard when this was drawn last, and whether something was wrong with its text.
    pub seen: (Option<(Part, usize)>, bool),
    /// For the next field that is added.
    next: usize,
    backspace: Backspace,
    /// The keyboard is on its way to the field before one that Backspace took away.
    goes_back: bool,
    /// Stops for the keyboard: the picture, its two buttons, the genres, Cancel and Save.
    pub stops: [FocusHandle; 6],
}

impl EventEmitter<FormEvent> for TagForm {}

/// Inside a field, for a button at its end.
const ROOM: Pixels = px(28.);

impl Field {
    /// The ids, the names and the room for the buttons, which all go by the place of a field.
    fn name_rows(&self, cx: &mut App) {
        if !self.part.is_list() {
            return;
        }
        let count = self.rows.len();
        for (at, row) in self.rows.iter().enumerate() {
            let (id, name) = self.part.names_at(at);
            let buttons = (count > 1) as usize + (at + 1 == count) as usize;
            row.input.update(cx, |input, cx| {
                input.set_id(id, cx);
                input.set_name(name, cx);
                input.set_trailing_space(ROOM * buttons, cx);
            });
        }
    }
}

impl TagForm {
    pub fn new(
        item: SelectedItem,
        path: PathBuf,
        tags: &Tags,
        had_cover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut next = 0;
        let fields = Part::ALL.map(|part| {
            let rows: Vec<Row> = part
                .of(tags)
                .into_iter()
                .map(|text| {
                    next += 1;
                    Self::row(part, next, text, window, cx)
                })
                .collect();
            let field = Field {
                part,
                before: rows
                    .iter()
                    .map(|row| row.input.read(cx).text().clone())
                    .collect(),
                rows,
                add: cx.focus_handle().tab_index(0).tab_stop(true),
            };
            field.name_rows(cx);
            field
        });
        Self {
            item,
            path,
            fields: fields.into(),
            had_cover,
            cover: Cover::Keep,
            saving: false,
            reading: false,
            problem: None,
            scroll: ScrollHandle::new(),
            seen: (Some((Part::Title, 1)), false),
            next,
            backspace: Backspace::default(),
            goes_back: false,
            stops: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
        }
    }

    fn row(
        part: Part,
        number: usize,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Row {
        let (id, name) = part.names();
        let input = cx.new(|cx| TextField::new(id, name, window, cx).with_text(text));
        if part == Part::Genre {
            input.update(cx, |input, cx| input.set_trailing_space(ROOM, cx));
        }
        let heard = cx.subscribe(&input, |form: &mut Self, _, _, cx| {
            form.check(cx);
            cx.notify();
        });
        // As in Windows' own dialogs: who comes with Tab writes over what is there.
        let (handle, field) = (input.focus_handle(cx), input.downgrade());
        let focused = cx.on_focus(&handle, window, move |form, window, cx| {
            if std::mem::take(&mut form.goes_back) {
                // The next Backspace would take all of a name that is selected.
                field
                    .update(cx, |field, cx| {
                        let end = field.text().len();
                        field.select(end..end, cx);
                    })
                    .ok();
            } else if window.last_input_was_keyboard() {
                field.update(cx, |field, cx| field.select_all(cx)).ok();
            }
        });
        Row {
            number,
            input,
            at: BoundsProbe::new(),
            remove: cx.focus_handle().tab_index(0).tab_stop(true),
            _follow: [heard, focused],
        }
    }

    fn field(&self, part: Part) -> &Field {
        let field = self.fields.iter().find(|field| field.part == part);
        // `new` makes one for each part.
        field.unwrap_or(&self.fields[0])
    }

    /// The fields of a part, of which there is always one.
    pub fn rows(&self, part: Part) -> &[Row] {
        &self.field(part).rows
    }

    pub fn input(&self, part: Part) -> &Entity<TextField> {
        &self.rows(part)[0].input
    }

    /// The button for another artist.
    pub fn add_stop(&self, part: Part) -> &FocusHandle {
        &self.field(part).add
    }

    /// The field that has the keyboard.
    pub fn focused(&self, window: &Window, cx: &App) -> Option<(Part, usize)> {
        self.fields.iter().find_map(|field| {
            let mut rows = field.rows.iter();
            let at = rows.position(|row| row.input.focus_handle(cx).is_focused(window));
            at.map(|at| (field.part, at))
        })
    }

    /// Another field after the last one. The keyboard goes there.
    pub fn add_name(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || !part.is_list() {
            return;
        }
        self.next += 1;
        let row = Self::row(part, self.next, String::new(), window, cx);
        window.focus(&row.input.focus_handle(cx), cx);
        if let Some(field) = self.fields.iter_mut().find(|field| field.part == part) {
            field.rows.push(row);
            field.name_rows(cx);
        }
        cx.notify();
    }

    /// Whether a field was there when the form was opened. The others come in softly.
    pub fn is_new(&self, row: &Row) -> bool {
        let at_first: usize = self.fields.iter().map(|field| field.before.len()).sum();
        row.number > at_first
    }

    /// Takes a field away. If it had the keyboard, the one that `takes_over` gets it.
    pub fn remove_name(
        &mut self,
        part: Part,
        at: usize,
        takes_over: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saving = self.saving;
        let Some(field) = self.fields.iter_mut().find(|field| field.part == part) else {
            return;
        };
        if saving || field.rows.len() < 2 || at >= field.rows.len() {
            return;
        }
        let row = field.rows.remove(at);
        field.name_rows(cx);
        if row.input.focus_handle(cx).is_focused(window) || row.remove.is_focused(window) {
            let next = &field.rows[takes_over.min(field.rows.len() - 1)].input;
            window.focus(&next.focus_handle(cx), cx);
        }
        self.check(cx);
        cx.notify();
    }

    /// Enter in a field. `false` if it is for saving.
    pub fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((part, at)) = self.focused(window, cx).filter(|(part, _)| part.is_list()) else {
            return false;
        };
        let rows = self.rows(part);
        // Nobody needs a second empty one.
        let adds = at + 1 == rows.len() && !rows[at].input.read(cx).text().trim().is_empty();
        if adds {
            self.add_name(part, window, cx);
        }
        adds
    }

    /// Backspace, before a field hears of it. `true` if it isn't for the field.
    pub fn backspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.backspace {
            Backspace::Field => return true,
            Backspace::Letters => return false,
            Backspace::Up => self.backspace = Backspace::Letters,
        }
        let extra = self
            .focused(window, cx)
            .filter(|(part, at)| *at > 0 && self.rows(*part)[*at].input.read(cx).text().is_empty());
        let Some((part, at)) = extra.filter(|_| !self.saving) else {
            return false;
        };
        self.backspace = Backspace::Field;
        self.goes_back = true;
        self.remove_name(part, at, at - 1, window, cx);
        true
    }

    pub fn key_is_up(&mut self) {
        self.backspace = Backspace::Up;
    }

    /// The picture as it would be saved. `kept` is the one of the file.
    pub fn art(&self, kept: Option<Art>) -> Option<Art> {
        match &self.cover {
            Cover::Keep => kept,
            Cover::Remove => None,
            Cover::New { picture, size, .. } => Some(Art {
                image: picture.clone(),
                size: *size,
            }),
        }
    }

    /// What is said about a large picture that was chosen. It can be saved all the same.
    pub fn picture_note(&self, cx: &App) -> Option<SharedString> {
        let Cover::New { file, .. } = &self.cover else {
            return None;
        };
        let size = file.len() as u64;
        (size > LARGE_PICTURE).then(|| {
            let size = Previews::environment(cx).services.format.size(size);
            format!(
                "This picture is {size}. Large pictures make the file slow to open in some players."
            )
            .into()
        })
    }

    pub fn has_picture(&self) -> bool {
        match self.cover {
            Cover::Keep => self.had_cover,
            Cover::Remove => false,
            Cover::New { .. } => true,
        }
    }

    fn texts(&self, part: Part, cx: &App) -> Vec<SharedString> {
        let rows = self.rows(part).iter();
        rows.map(|row| row.input.read(cx).text().clone()).collect()
    }

    pub fn is_changed(&self, part: Part, cx: &App) -> bool {
        let (now, before) = (self.texts(part, cx), &self.field(part).before);
        match part.is_list() {
            true => filled(&now) != filled(before),
            false => now != *before,
        }
    }

    /// Whether one of the fields of a part says something else than the one in its place did.
    pub fn is_row_changed(&self, part: Part, at: usize, cx: &App) -> bool {
        let (rows, before) = (self.rows(part), &self.field(part).before);
        let text = rows[at].input.read(cx).text();
        self.is_changed(part, cx)
            && (before.get(at).map_or("", |before| before.as_str()) != text.as_str()
                // One that was after the last is gone.
                || at + 1 == rows.len() && rows.len() < before.len())
    }

    /// What is said about a slash in the name of an artist. Only the older kind of tag separates with it, which is the one
    /// that is written for no more than one album artist.
    pub fn slash_note(&self, cx: &App) -> Option<&'static str> {
        let is_older = |albums: &[SharedString]| filled(albums).len() < 2;
        let albums = &self.field(Part::AlbumArtist).before;
        let becomes_older = !is_older(albums);
        (is_older(&self.texts(Part::AlbumArtist, cx))
            && (self.is_changed(Part::Artist, cx) || becomes_older)
            && self.texts(Part::Artist, cx).iter().any(|name| name.contains('/')))
        .then_some(
            "A slash separates artists in this kind of file, so other programs will read this as two.",
        )
    }

    /// Whether there is anything to save.
    pub fn is_dirty(&self, cx: &App) -> bool {
        !matches!(self.cover, Cover::Keep) || Part::ALL.iter().any(|it| self.is_changed(*it, cx))
    }

    pub fn problem_of(&self, part: Part, cx: &App) -> Option<&'static str> {
        // What a file already says is nobody's mistake here, unless it is changed.
        if !self.is_changed(part, cx) {
            return None;
        }
        part.problem(self.input(part).read(cx).text())
    }

    pub fn can_save(&self, cx: &App) -> bool {
        !self.saving
            && !self.reading
            && self.is_dirty(cx)
            && Part::ALL
                .iter()
                .all(|it| self.problem_of(*it, cx).is_none())
    }

    fn check(&self, cx: &mut Context<Self>) {
        for field in &self.fields {
            let problem = self.problem_of(field.part, cx).map(Into::into);
            field.rows[0]
                .input
                .update(cx, |input, cx| input.set_error(problem, cx));
        }
    }

    pub fn set_genre(&mut self, genre: &str, cx: &mut Context<Self>) {
        let genre = SharedString::from(genre.to_owned());
        self.input(Part::Genre)
            .clone()
            .update(cx, |input, cx| input.set_text(genre, cx));
        cx.notify();
    }

    // --- The picture ---

    /// Asks for a picture file.
    pub fn choose_picture(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| match picked.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |form, cx| form.take_picture_file(path, cx))
                        .ok();
                }
            }
            Ok(Err(error)) => log::warn!("can't choose a file: {error:#}"),
            _ => {}
        })
        .detach();
    }

    pub fn take_picture_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.take_picture(
            move || {
                let about = std::fs::metadata(&path)?;
                if about.len() > LARGEST_PICTURE {
                    return Err(std::io::ErrorKind::FileTooLarge.into());
                }
                std::fs::read(&path)
            },
            cx,
        );
    }

    /// Takes the picture on the clipboard.
    pub fn paste_picture(&mut self, cx: &mut Context<Self>) {
        let clipboard = Previews::environment(cx).services.clipboard.clone();
        if self.saving || !clipboard.has_picture() {
            return;
        }
        let (reply, pasted) = futures::channel::oneshot::channel();
        clipboard.content(Box::new(move |content| _ = reply.send(content)));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(Pasted::Picture(file)))) = pasted.await {
                this.update(cx, |form, cx| form.take_picture(move || Ok(file), cx))
                    .ok();
            }
        })
        .detach();
    }

    pub fn remove_picture(&mut self, cx: &mut Context<Self>) {
        self.cover = match self.had_cover {
            true => Cover::Remove,
            false => Cover::Keep,
        };
        self.problem = None;
        cx.notify();
    }

    fn take_picture(
        &mut self,
        read: impl FnOnce() -> std::io::Result<Vec<u8>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.reading {
            return;
        }
        self.reading = true;
        self.problem = None;
        let read = apart(move || {
            let file = read().map_err(|error| match error.kind() {
                std::io::ErrorKind::FileTooLarge => TOO_LARGE,
                _ => UNREADABLE,
            })?;
            if file.len() as u64 > LARGEST_PICTURE {
                return Err(TOO_LARGE);
            }
            const NEITHER: &str = "Choose a JPEG or PNG picture.";
            let picture = bex_tags::Picture::new(file.clone()).ok_or(NEITHER)?;
            let shown = audio::cover(file, THUMB, &Cancel::new()).ok_or(NEITHER)?;
            Ok((picture.data, shown))
        });
        cx.spawn(async move |this, cx| {
            let read: Result<_, &'static str> = read.await.unwrap_or(Err(UNREADABLE));
            this.update(cx, |form, cx| {
                form.reading = false;
                match read {
                    Ok((file, shown)) => {
                        form.cover = Cover::New {
                            file,
                            size: (shown.width(), shown.height()),
                            tint: audio::tint(&shown),
                            picture: Pic::new(shown),
                        };
                    }
                    Err(says) => form.fail(says),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn fail(&mut self, says: impl Into<SharedString>) {
        self.problem = Some(Problem {
            says: says.into(),
            programs: Vec::new(),
        });
    }

    // --- Saving ---

    /// Writes what was changed into the file. What it said elsewhere meanwhile stays: the tags are read once more before.
    /// `player` is what plays the file now, and `source` what has it open; both let go of it first.
    pub fn save(
        &mut self,
        player: Option<Player>,
        source: Option<Arc<dyn bex_preview::ByteSource>>,
        cx: &mut Context<Self>,
    ) {
        if self.saving {
            return;
        }
        (self.saving, self.problem) = (true, None);
        let changed: Vec<(Part, Vec<SharedString>)> = Part::ALL
            .into_iter()
            .filter(|part| self.is_changed(*part, cx))
            .map(|part| (part, self.texts(part, cx)))
            .collect();
        let (path, cover) = (self.path.clone(), self.cover.clone());
        let ops = Previews::environment(cx).services.fast_ops.clone();
        let place = self.item.location.clone();
        let name = self.item.entry.name.display().to_string();
        let closing = apart(move || {
            if let Some(player) = player {
                player.close(LET_GO);
            }
            if let Some(source) = source {
                source.release();
            }
            let saved = write(&path, &changed, &cover);
            saved.map_err(|error| {
                log::warn!("the tags were not saved: {error}");
                let used_by = match (error.kind(), place.local()) {
                    (ErrorKind::InUse, Some(path)) => ops.used_by(path),
                    _ => Vec::new(),
                };
                Problem {
                    says: sentence(&error, &name, &place, &used_by),
                    programs: used_by.into_iter().filter(|it| it.can_close).collect(),
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let saved = closing.await.unwrap_or_else(|_| {
                Err(Problem {
                    says: "The tags could not be saved.".into(),
                    programs: Vec::new(),
                })
            });
            this.update(cx, |form, cx| {
                form.saving = false;
                match saved {
                    Ok((tags, about)) => cx.emit(FormEvent::Saved(Box::new(Written {
                        tags,
                        about,
                        cover: form.cover.clone(),
                    }))),
                    Err(problem) => {
                        form.problem = Some(problem);
                        cx.emit(FormEvent::Failed);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Asks the programs that have the file open to close. `then` runs when they have.
    pub fn close_programs(
        &mut self,
        then: impl FnOnce(&mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(problem) = self.problem.clone().filter(|_| !self.saving) else {
            return;
        };
        self.saving = true;
        let ops = Previews::environment(cx).services.fast_ops.clone();
        let closed = apart(move || ops.close_programs(&problem.programs, &|| true));
        cx.spawn(async move |this, cx| {
            let closed = closed.await.unwrap_or(false);
            this.update(cx, |form, cx| {
                form.saving = false;
                cx.notify();
            })
            .ok();
            if closed {
                cx.update(then);
            }
        })
        .detach();
        cx.notify();
    }
}

/// Runs something that may wait for a disk or a server on a thread of its own. GPUI's own threads are few, and one that
/// waits is missing everywhere else.
fn apart<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> futures::channel::oneshot::Receiver<T> {
    let (reply, done) = futures::channel::oneshot::channel();
    let thread = std::thread::Builder::new().name("bex-tags".into());
    if let Err(error) = thread.spawn(move || _ = reply.send(work())) {
        log::warn!("no thread for the tags: {error}"); // the answer is that there is none
    }
    done
}

fn write(
    path: &std::path::Path,
    changed: &[(Part, Vec<SharedString>)],
    cover: &Cover,
) -> bex_tags::Result<(Tags, Option<std::fs::Metadata>)> {
    let mut tags = bex_tags::read(path)?.tags;
    for (part, texts) in changed {
        part.put(texts, &mut tags);
    }
    match cover {
        Cover::Keep => {}
        Cover::Remove => tags.picture = None,
        Cover::New { file, .. } => {
            tags.picture = bex_tags::Picture::new(file.clone());
        }
    }
    let mut tags = bex_tags::write(path, &tags)?;
    tags.picture = None;
    Ok((tags, std::fs::metadata(path).ok()))
}

/// Why the tags could not be saved.
fn sentence(error: &Error, name: &str, place: &Location, used_by: &[Program]) -> SharedString {
    if error.reason() == Some(Reason::ReadOnly) {
        return format!("“{name}” is read-only.").into();
    }
    match error.kind() {
        // Not Windows says no but Bex itself: the new file would not have the permissions of the old one.
        ErrorKind::AccessDenied if error.code().is_none() => {
            format!("Bex can't save “{name}” here without changing who may open it.")
        }
        ErrorKind::AccessDenied => format!("You don't have permission to change “{name}”."),
        ErrorKind::InUse => {
            let mut programs: Vec<&str> = used_by.iter().map(|it| it.name.as_str()).collect();
            programs.dedup();
            match programs.as_slice() {
                [] => format!("“{name}” is open in another program."),
                [one] => format!("“{name}” is open in {one}."),
                [first, .., last] => format!("“{name}” is open in {first} and {last}."),
            }
        }
        ErrorKind::Offline => {
            let path = place.local();
            match path.and_then(|path| Some(path.server()?.display().to_string())) {
                Some(server) => format!("The connection to {server} was lost."),
                None => format!("The connection to the drive of “{name}” was lost."),
            }
        }
        ErrorKind::NotFound => format!("“{name}” was moved or deleted."),
        ErrorKind::NoSpace => "There isn't enough space on the drive.".into(),
        ErrorKind::Changed => format!("Another program has just changed “{name}”. Save again."),
        ErrorKind::Unsupported => format!("“{name}” isn't an MP3 that tags can be written to."),
        _ => format!("The tags of “{name}” could not be saved."),
    }
    .into()
}

/// "Close PowerPoint": the button after "is open in".
pub(crate) fn close_button(programs: &[Program]) -> Option<SharedString> {
    let mut names: Vec<&str> = programs.iter().map(|it| it.name.as_str()).collect();
    names.dedup();
    Some(match names.as_slice() {
        [] => return None,
        [one] if one.chars().count() <= 22 => format!("Close {one}").into(),
        [_] => "Close it".into(),
        _ => "Close them".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form without its picture and its buttons.
    struct Host(Entity<TagForm>);

    impl gpui::Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
            use gpui::ParentElement as _;
            let form = self.0.read(cx);
            let rows = form.fields.iter().flat_map(|field| &field.rows);
            gpui::div().children(rows.map(|row| row.input.clone()))
        }
    }

    fn with_artists(
        artists: &[&str],
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<TagForm>, gpui::VisualTestContext) {
        cx.update(|cx| bex_ui::Theme::init(bex_ui::ThemeChoice::Light, cx));
        let tags = Tags {
            artists: artists.iter().map(|name| (*name).to_owned()).collect(),
            ..Tags::default()
        };
        let path = std::env::temp_dir().join("a.mp3");
        let item = SelectedItem {
            location: bex_core::path::LocalPath::from_path(&path).unwrap().into(),
            entry: bex_core::Entry::file("a.mp3", 3),
        };
        let window = cx.add_window(|window, cx| {
            Host(cx.new(|cx| TagForm::new(item, path, &tags, false, window, cx)))
        });
        let form = window.read_with(cx, |host, _| host.0.clone()).unwrap();
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        draw(&mut cx);
        (form, cx)
    }

    /// The fields hear that the keyboard has come only when they are drawn.
    fn draw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn enter_adds_an_artist_and_backspace_takes_an_empty_one_away(cx: &mut gpui::TestAppContext) {
        let (form, mut cx) = with_artists(&["Ann", "Ben"], cx);
        let cx = &mut cx;
        let on = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| form.read(cx).focused(window, cx))
        };
        let enter = |cx: &mut gpui::VisualTestContext| {
            let adds = cx.update(|window, cx| form.update(cx, |form, cx| form.enter(window, cx)));
            draw(cx);
            adds
        };
        let backspace = |cx: &mut gpui::VisualTestContext| {
            let took =
                cx.update(|window, cx| form.update(cx, |form, cx| form.backspace(window, cx)));
            draw(cx);
            took
        };
        let second = cx.update(|window, cx| {
            let input = form.read(cx).rows(Part::Artist)[1].input.clone();
            window.focus(&input.focus_handle(cx), cx);
            input
        });
        // Only who comes with the keyboard finds the text selected.
        cx.simulate_keystrokes("f9");
        draw(cx);
        assert!(enter(cx));
        assert_eq!(on(cx), Some((Part::Artist, 2)));
        // A second empty one helps nobody: this Enter is for saving.
        assert!(!enter(cx));
        cx.update(|_, cx| assert!(!form.read(cx).is_changed(Part::Artist, cx)));

        assert!(backspace(cx));
        assert_eq!(on(cx), Some((Part::Artist, 1)));
        // With the name selected, the next Backspace would take all of it.
        cx.update(|_, cx| assert_eq!(second.read(cx).selection(), 3..3));
        // The key is still down, and does nothing to the name.
        assert!(backspace(cx));
        form.update(cx, |form, _| form.key_is_up());
        assert!(!backspace(cx));

        // Held down in a field with letters it stops once there are none.
        form.update(cx, |form, _| form.key_is_up());
        assert!(enter(cx));
        let third = cx.update(|_, cx| form.read(cx).rows(Part::Artist)[2].input.clone());
        third.update(cx, |field, cx| field.set_text("C", cx));
        assert!(!backspace(cx));
        third.update(cx, |field, cx| field.set_text("", cx));
        assert!(!backspace(cx));
        assert_eq!(on(cx), Some((Part::Artist, 2)));
    }

    #[gpui::test]
    fn what_is_said_about_a_slash(cx: &mut gpui::TestAppContext) {
        let (form, mut cx) = with_artists(&["Ann"], cx);
        let cx = &mut cx;
        let type_in = |part, at: usize, text: &'static str, cx: &mut gpui::VisualTestContext| {
            let input = cx.update(|_, cx| form.read(cx).rows(part)[at].input.clone());
            input.update(cx, |field, cx| field.set_text(text, cx));
        };
        let note = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| form.read(cx).slash_note(cx).is_some())
        };
        assert!(!note(cx));
        type_in(Part::Artist, 0, "AC/DC", cx);
        assert!(note(cx));
        // Two album artists make it the newer kind of tag, which has no need of the slash.
        type_in(Part::AlbumArtist, 0, "Cara", cx);
        cx.update(|window, cx| {
            form.update(cx, |form, cx| form.add_name(Part::AlbumArtist, window, cx))
        });
        type_in(Part::AlbumArtist, 1, "Dee", cx);
        assert!(!note(cx));
        // The first field can go as well.
        cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                form.remove_name(Part::AlbumArtist, 0, 0, window, cx)
            });
            let texts = form.read(cx).texts(Part::AlbumArtist, cx);
            assert_eq!(texts, ["Dee"]);
        });
        assert!(note(cx));
    }

    #[test]
    fn numbers_and_years() {
        for text in ["", " 3 ", "3/12", " 3 / 12 ", "9999"] {
            assert_eq!(Part::Track.problem(text), None, "{text}");
            assert_eq!(Part::Disc.problem(text), None, "{text}");
        }
        for text in [
            "A1", "/", "/12", "3/", "3/12/1", "3 of 12", "+3", "3/-1", "10000", "٣",
        ] {
            assert!(Part::Track.problem(text).is_some(), "{text}");
            assert!(Part::Disc.problem(text).is_some(), "{text}");
        }
        assert_eq!(Part::Year.problem("2019"), None);
        assert!(Part::Year.problem("19").is_some());
        // Four letters of another script are not four digits.
        assert!(Part::Year.problem("שנים").is_some());
    }

    #[test]
    fn what_is_put_into_the_tags() {
        let mut tags = Tags {
            artists: vec!["A".into()],
            track_total: Some(9),
            lyrics: Some("La la".into()),
            ..Tags::default()
        };
        let texts = |texts: &[&'static str]| -> Vec<SharedString> {
            texts.iter().map(|text| (*text).into()).collect()
        };
        Part::Title.put(&texts(&[" שלום "]), &mut tags);
        Part::Artist.put(&texts(&["  "]), &mut tags);
        Part::AlbumArtist.put(&texts(&["ב", "", " A ", "A", "ב"]), &mut tags);
        Part::Track.put(&texts(&["7"]), &mut tags);
        Part::Disc.put(&texts(&["1 / 2"]), &mut tags);
        assert_eq!(tags.title.as_deref(), Some("שלום"));
        assert!(tags.artists.is_empty());
        assert_eq!(tags.album_artists, ["ב", "A"]);
        assert_eq!((tags.track, tags.track_total), (Some(7), None));
        assert_eq!((tags.disc, tags.disc_total), (Some(1), Some(2)));
        assert_eq!(Part::Disc.of(&tags), ["1/2"]);
        assert_eq!(Part::Track.of(&tags), ["7"]);
        assert_eq!(Part::Artist.of(&tags), [""]);
        assert_eq!(tags.lyrics.as_deref(), Some("La la"));
    }

    #[test]
    fn why_it_was_not_saved() {
        let says = |kind, place: &str, programs: &[&str]| {
            let programs: Vec<_> = programs
                .iter()
                .map(|name| Program {
                    name: (*name).into(),
                    id: 1,
                    can_close: true,
                    holds: bex_core::LocalPath::parse(r"C:\a.mp3").unwrap(),
                })
                .collect();
            let place = Location::parse(place).unwrap();
            sentence(&Error::new(kind), "a.mp3", &place, &programs).to_string()
        };
        assert_eq!(
            says(ErrorKind::InUse, r"C:\a.mp3", &["Player"]),
            "“a.mp3” is open in Player."
        );
        assert_eq!(
            says(ErrorKind::InUse, r"C:\a.mp3", &[]),
            "“a.mp3” is open in another program."
        );
        assert_eq!(
            says(ErrorKind::Offline, r"\\nas\music\a.mp3", &[]),
            "The connection to nas was lost."
        );
    }
}
