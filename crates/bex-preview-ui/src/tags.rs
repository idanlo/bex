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
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _, ScrollHandle,
    SharedString, Subscription, Window, px,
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
    TrackTotal,
    Disc,
    DiscTotal,
    Year,
    Genre,
    Composer,
    Comment,
}

impl Part {
    pub const ALL: [Self; 12] = [
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::AlbumArtist,
        Self::Track,
        Self::TrackTotal,
        Self::Disc,
        Self::DiscTotal,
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
            Self::Track => ("tags.track", "Track number"),
            Self::TrackTotal => ("tags.track_total", "Number of tracks"),
            Self::Disc => ("tags.disc", "Disc number"),
            Self::DiscTotal => ("tags.disc_total", "Number of discs"),
            Self::Year => ("tags.year", "Year"),
            Self::Genre => ("tags.genre", "Genre"),
            Self::Composer => ("tags.composer", "Composer"),
            Self::Comment => ("tags.comment", "Comment"),
        }
    }

    pub fn name(self) -> &'static str {
        self.names().1
    }

    fn of(self, tags: &Tags) -> String {
        let text = |text: &Option<String>| text.clone().unwrap_or_default();
        let number = |number: Option<u32>| number.map(|it| it.to_string()).unwrap_or_default();
        match self {
            Self::Title => text(&tags.title),
            Self::Artist => text(&tags.artist),
            Self::Album => text(&tags.album),
            Self::AlbumArtist => text(&tags.album_artist),
            Self::Track => number(tags.track),
            Self::TrackTotal => number(tags.track_total),
            Self::Disc => number(tags.disc),
            Self::DiscTotal => number(tags.disc_total),
            Self::Year => text(&tags.year),
            Self::Genre => text(&tags.genre),
            Self::Composer => text(&tags.composer),
            Self::Comment => text(&tags.comment),
        }
    }

    fn put(self, text: &str, tags: &mut Tags) {
        let trimmed = text.trim();
        let text = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        let number = trimmed.parse().ok();
        match self {
            Self::Title => tags.title = text,
            Self::Artist => tags.artist = text,
            Self::Album => tags.album = text,
            Self::AlbumArtist => tags.album_artist = text,
            Self::Track => tags.track = number,
            Self::TrackTotal => tags.track_total = number,
            Self::Disc => tags.disc = number,
            Self::DiscTotal => tags.disc_total = number,
            Self::Year => tags.year = text,
            Self::Genre => tags.genre = text,
            Self::Composer => tags.composer = text,
            Self::Comment => tags.comment = text,
        }
    }

    /// What is wrong with a text. `whole` is the text of the number that this one is the total of.
    fn problem(self, text: &str, whole: &str) -> Option<&'static str> {
        let text = text.trim();
        match self {
            _ if text.is_empty() => None,
            Self::Track | Self::TrackTotal | Self::Disc | Self::DiscTotal => {
                if !text.parse::<u32>().is_ok_and(|number| number <= 9_999) {
                    Some("Enter a number.")
                } else if whole.trim().is_empty() && self != Self::Track && self != Self::Disc {
                    Some("The number before it is missing.")
                } else {
                    None
                }
            }
            Self::Year if text.len() != 4 || !text.bytes().all(|b| b.is_ascii_digit()) => {
                Some("Year takes four digits.")
            }
            _ => None,
        }
    }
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

struct Field {
    part: Part,
    input: Entity<TextField>,
    /// What it said at first, as the field shows it.
    before: SharedString,
    at: BoundsProbe,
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
    pub seen: (Option<Part>, bool),
    /// Stops for the keyboard: the picture, its two buttons, the genres, Cancel and Save.
    pub stops: [FocusHandle; 6],
    _follow: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for TagForm {}

impl TagForm {
    pub fn new(
        item: SelectedItem,
        path: PathBuf,
        tags: &Tags,
        had_cover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut follow = Vec::new();
        let fields = Part::ALL.map(|part| {
            let (id, name) = part.names();
            let text = part.of(tags);
            let input = cx.new(|cx| TextField::new(id, name, window, cx).with_text(text));
            if part == Part::Genre {
                input.update(cx, |input, cx| input.set_trailing_space(px(28.), cx));
            }
            follow.push(cx.subscribe(&input, |form: &mut Self, _, _, cx| {
                form.check(cx);
                cx.notify();
            }));
            // As in Windows' own dialogs: who comes with Tab writes over what is there.
            let (handle, field) = (input.focus_handle(cx), input.downgrade());
            follow.push(cx.on_focus(&handle, window, move |_, window, cx| {
                if window.last_input_was_keyboard() {
                    field.update(cx, |field, cx| field.select_all(cx)).ok();
                }
            }));
            let before = input.read(cx).text().clone();
            Field {
                part,
                input,
                before,
                at: BoundsProbe::new(),
            }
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
            seen: (Some(Part::Title), false),
            stops: std::array::from_fn(|_| cx.focus_handle().tab_index(0).tab_stop(true)),
            _follow: follow,
        }
    }

    pub fn input(&self, part: Part) -> &Entity<TextField> {
        let field = self.fields.iter().find(|field| field.part == part);
        // `new` makes one for each part.
        &field.unwrap_or(&self.fields[0]).input
    }

    pub fn probe(&self, part: Part) -> &BoundsProbe {
        let field = self.fields.iter().find(|field| field.part == part);
        &field.unwrap_or(&self.fields[0]).at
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

    fn text(&self, part: Part, cx: &App) -> SharedString {
        self.input(part).read(cx).text().clone()
    }

    pub fn is_changed(&self, part: Part, cx: &App) -> bool {
        let field = self.fields.iter().find(|field| field.part == part);
        field.is_some_and(|field| *field.input.read(cx).text() != field.before)
    }

    /// Whether there is anything to save.
    pub fn is_dirty(&self, cx: &App) -> bool {
        !matches!(self.cover, Cover::Keep) || Part::ALL.iter().any(|it| self.is_changed(*it, cx))
    }

    pub fn problem_of(&self, part: Part, cx: &App) -> Option<&'static str> {
        // What a file already says is nobody's mistake here, unless it is changed.
        let whole = match part {
            Part::TrackTotal => Part::Track,
            Part::DiscTotal => Part::Disc,
            _ => part,
        };
        if !self.is_changed(part, cx) && !self.is_changed(whole, cx) {
            return None;
        }
        part.problem(&self.text(part, cx), &self.text(whole, cx))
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
            field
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
        let changed: Vec<(Part, SharedString)> = Part::ALL
            .into_iter()
            .filter(|part| self.is_changed(*part, cx))
            .map(|part| (part, self.text(part, cx)))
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
    changed: &[(Part, SharedString)],
    cover: &Cover,
) -> bex_tags::Result<(Tags, Option<std::fs::Metadata>)> {
    let mut tags = bex_tags::read(path)?.tags;
    for (part, text) in changed {
        part.put(text, &mut tags);
    }
    match cover {
        Cover::Keep => {}
        Cover::Remove => tags.picture = None,
        Cover::New { file, .. } => {
            tags.picture = bex_tags::Picture::new(file.clone());
        }
    }
    bex_tags::write(path, &tags)?;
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

    #[test]
    fn numbers_and_years() {
        assert_eq!(Part::Track.problem("", ""), None);
        assert_eq!(Part::Track.problem(" 3 ", " 3 "), None);
        assert!(Part::Track.problem("A1", "A1").is_some());
        assert!(Part::TrackTotal.problem("12", "").is_some());
        assert_eq!(Part::TrackTotal.problem("12", "3"), None);
        assert_eq!(Part::Year.problem("2019", "2019"), None);
        assert!(Part::Year.problem("19", "19").is_some());
        // Four letters of another script are not four digits.
        assert!(Part::Year.problem("שנים", "שנים").is_some());
    }

    #[test]
    fn what_is_put_into_the_tags() {
        let mut tags = Tags {
            artist: Some("A".into()),
            lyrics: Some("La la".into()),
            ..Tags::default()
        };
        Part::Title.put(" שלום ", &mut tags);
        Part::Artist.put("  ", &mut tags);
        Part::Track.put("7", &mut tags);
        assert_eq!(tags.title.as_deref(), Some("שלום"));
        assert_eq!((tags.artist, tags.track), (None, Some(7)));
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
