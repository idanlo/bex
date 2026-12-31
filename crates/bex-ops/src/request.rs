//! What can be asked for, and what can be asked back.

use std::time::Duration;

use bex_core::{
    entry::{Entry, Time},
    error::{Error, ErrorKind, Reason},
    location::Location,
    name::Name,
};
use bex_platform::{Owner, Program, Secret};
use serde::{Deserialize, Serialize};

/// An item to work on.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// Where it is.
    pub at: Location,
    /// What the listing said about it. Saves a request on S3 and in archives. Items on disks are looked at again
    /// anyway, because that is quick and a listing may be old.
    pub entry: Option<Entry>,
}

impl Source {
    /// An item with what a listing knows about it.
    pub fn new(at: Location, entry: Entry) -> Self {
        let entry = Some(entry);
        Self { at, entry }
    }
}

impl From<Location> for Source {
    fn from(at: Location) -> Self {
        Self { at, entry: None }
    }
}

/// What to do when something has the name already.
///
/// This is about what was there before the job. Two of its own items with one name are both kept, also with
/// [`Replace`](Self::Replace) and [`ReplaceOlder`](Self::ReplaceOlder): the second one gets a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnConflict {
    /// Leave the item for later, go on with the rest, and ask.
    Ask,
    /// Replace the file that is there. The old one stays complete until the new one is.
    Replace,
    /// Leave the item out.
    Skip,
    /// Give the new one a number: `report (2).pdf`.
    KeepBoth,
    /// Replace what is older than the new one, and leave out the rest.
    ReplaceOlder,
    /// Report it as a [`ProblemKind::NameTaken`] and don't ask. Usual for renaming, where the person types again.
    Fail,
}

/// What to do when an item can't be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnError {
    /// Leave the item for later, go on with the rest, and ask.
    Ask,
    /// Leave the item out and list it in [`Outcome::problems`]. A full disk or a lost connection ends the job.
    Skip,
}

/// Something to do. Build it with one of the functions, then hand it to [`Engine::start`](crate::Engine::start).
///
/// ```
/// # use bex_core::location::Location;
/// # use bex_ops::{OnConflict, Request};
/// # let at = |text| Location::parse(text).unwrap();
/// let request = Request::copy([at(r"C:\a.txt"), at(r"C:\photos")], at(r"D:\backup"))
///     .on_conflict(OnConflict::ReplaceOlder);
/// ```
#[derive(Clone, Debug)]
pub struct Request {
    pub(crate) what: What,
    pub(crate) on_conflict: OnConflict,
    pub(crate) on_error: OnError,
    pub(crate) now: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum What {
    Copy(Vec<Source>, Location),
    Move(Vec<Source>, Location),
    Recycle(Vec<Source>),
    Delete(Vec<Source>),
    Rename(Vec<(Source, Name)>),
    NewFolder(Location, Name),
    NewFile(Location, Name),
}

impl What {
    /// The first whole drive that this would take away from where it is.
    pub fn takes_whole_drive(&self) -> Option<&Location> {
        let mut items: Box<dyn Iterator<Item = &Source>> = match self {
            Self::Move(items, _) | Self::Recycle(items) | Self::Delete(items) => {
                Box::new(items.iter())
            }
            Self::Rename(items) => Box::new(items.iter().map(|(item, _)| item)),
            Self::Copy(..) | Self::NewFolder(..) | Self::NewFile(..) => return None,
        };
        items
            .find(|item| is_whole_drive(&item.at))
            .map(|item| &item.at)
    }
}

impl Request {
    fn new(what: What, on_conflict: OnConflict) -> Self {
        Self {
            what,
            on_conflict,
            on_error: OnError::Ask,
            now: false,
        }
    }

    /// Copies items into a folder. Into the folder they are in, they become `report - Copy.pdf`.
    pub fn copy<S: Into<Source>>(items: impl IntoIterator<Item = S>, to: Location) -> Self {
        let items = items.into_iter().map(Into::into).collect();
        Self::new(What::Copy(items, to), OnConflict::Ask)
    }

    /// Moves items into a folder.
    pub fn move_to<S: Into<Source>>(items: impl IntoIterator<Item = S>, to: Location) -> Self {
        let items = items.into_iter().map(Into::into).collect();
        Self::new(What::Move(items, to), OnConflict::Ask)
    }

    /// Deletes items in a way that can be undone. Never for good: where there is no bin, that is a
    /// [`ProblemKind::NoRecycleBin`].
    pub fn recycle<S: Into<Source>>(items: impl IntoIterator<Item = S>) -> Self {
        Self::new(
            What::Recycle(items.into_iter().map(Into::into).collect()),
            OnConflict::Ask,
        )
    }

    /// Deletes items for good, read-only ones too. The person has to have said so before.
    pub fn delete<S: Into<Source>>(items: impl IntoIterator<Item = S>) -> Self {
        Self::new(
            What::Delete(items.into_iter().map(Into::into).collect()),
            OnConflict::Ask,
        )
    }

    /// Gives an item another name. If that is taken, the job ends with a [`ProblemKind::NameTaken`].
    pub fn rename(item: impl Into<Source>, name: Name) -> Self {
        Self::rename_many([(item.into(), name)])
    }

    /// Gives several items other names, in this order.
    pub fn rename_many(items: impl IntoIterator<Item = (Source, Name)>) -> Self {
        Self::new(What::Rename(items.into_iter().collect()), OnConflict::Fail)
    }

    /// Makes an empty folder. If the name is taken it gets a number: `New folder (2)`.
    pub fn new_folder(inside: Location, name: Name) -> Self {
        Self::new(What::NewFolder(inside, name), OnConflict::KeepBoth)
    }

    /// Makes an empty file. If the name is taken it gets a number.
    pub fn new_file(inside: Location, name: Name) -> Self {
        Self::new(What::NewFile(inside, name), OnConflict::KeepBoth)
    }

    /// What to do when a name is taken. Usually [`Ask`](OnConflict::Ask).
    pub fn on_conflict(mut self, rule: OnConflict) -> Self {
        self.on_conflict = rule;
        self
    }

    /// What to do when an item can't be done. Usually [`Ask`](OnError::Ask).
    pub fn on_error(mut self, rule: OnError) -> Self {
        self.on_error = rule;
        self
    }

    /// Don't wait for other jobs on the same disk.
    pub fn start_now(mut self) -> Self {
        self.now = true;
        self
    }
}

/// What a job does. Also what the undo command is named after: "Undo move".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobKind {
    /// Copies, uploads, downloads.
    Copy,
    /// Moves.
    Move,
    /// Deletes to the Recycle Bin.
    Recycle,
    /// Deletes for good.
    Delete,
    /// Renames.
    Rename,
    /// Makes a folder.
    NewFolder,
    /// Makes a file.
    NewFile,
    /// Extracts an archive. Done by `bex-archive` through [`Engine::run`](crate::Engine::run).
    Extract,
    /// Makes an archive, in the same way.
    Compress,
}

/// Whether a job takes back another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// It was asked for.
    Forward,
    /// It undoes a job of this [`JobKind`].
    Undo,
    /// It does it again after an undo.
    Redo,
}

/// Names a question. Numbers are not used twice within a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QuestionId(pub(crate) u64);

/// Something only the person can decide. The rest of the job goes on meanwhile.
#[derive(Clone, Debug)]
pub struct Question {
    /// For [`Job::answer`](crate::Job::answer).
    pub id: QuestionId,
    /// What it is about.
    pub ask: Ask,
}

/// The sorts of questions, which have a dialog each.
///
/// The last two only come from work that another engine does, through [`External::ask`](crate::External::ask). It doesn't
/// take `Rename` for a conflict.
#[derive(Clone, Debug)]
pub enum Ask {
    /// The name is taken. Answers: `Replace`, `ReplaceOlder`, `KeepBoth`, `Rename`, `Skip`.
    Conflict(Conflict),
    /// It can't be done. Answers: see [`ProblemKind`]. `TryAgain` and `Skip` always work.
    Problem(Problem),
    /// An archive has a password. Answers: `Password`, `Skip`.
    Password {
        /// The archive.
        at: Location,
        /// The one that was given last didn't fit.
        wrong: bool,
    },
    /// An archive would unpack to far more than it is, which can be an attack that fills the disk. Answers: `GoOn`,
    /// `Skip`.
    Large {
        /// The archive.
        at: Location,
        /// Bytes it says it has inside.
        unpacked: u64,
        /// Bytes it has now.
        packed: u64,
    },
}

/// Two files that want the same name.
#[derive(Clone, Debug)]
pub struct Conflict {
    /// The file that is being copied or moved.
    pub from: Location,
    /// The file that is there.
    pub to: Location,
    /// Facts about the one that is being copied or moved.
    pub new: Entry,
    /// Facts about the one that is there.
    pub old: Entry,
    /// The one that is there was put there by the same job, so replacing it loses something that was chosen as well.
    /// "Apply to all" with `Replace` or `ReplaceOlder` keeps both of these.
    pub from_this_job: bool,
}

/// How the new file compares to the one that is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    /// The new one changed later.
    Newer,
    /// The new one changed earlier.
    Older,
    /// The same size and date.
    Identical,
    /// The same date, another size.
    SameDate,
}

impl Conflict {
    /// Compares the dates. Two seconds apart is the same: FAT drives and archives don't count finer.
    pub fn age(&self) -> Age {
        if self.new.modified.since(self.old.modified) > SAME_DATE {
            Age::Newer
        } else if self.old.modified.since(self.new.modified) > SAME_DATE {
            Age::Older
        } else if self.new.size == self.old.size {
            Age::Identical
        } else {
            Age::SameDate
        }
    }

    /// Whether "replace older" replaces the one that is there: it is older, or it is empty. When Bex or the PC stops in
    /// the middle of a copy, empty files with today's date can stay behind. Taken for newer ones, they would be kept
    /// instead of what was to be copied.
    pub fn is_worth_replacing(&self) -> bool {
        let is_empty = self.old.size == 0 && self.new.size > 0 && !self.old.attrs.is_link();
        is_empty || self.age() == Age::Newer
    }

    /// What the dialog starts with: replace what is older, otherwise skip. Two items of one job are both wanted.
    pub fn suggested(&self) -> Answer {
        match self.is_worth_replacing() {
            _ if self.from_this_job => Answer::KeepBoth,
            true => Answer::Replace,
            false => Answer::Skip,
        }
    }
}

pub(crate) const SAME_DATE: Duration = Duration::from_secs(2);

pub(crate) fn same_date(a: Time, b: Time) -> bool {
    a.since(b) <= SAME_DATE && b.since(a) <= SAME_DATE
}

/// Why an item can't be done, as far as it matters for what to show and to offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProblemKind {
    /// A program has it open: see [`Problem::used_by`]. Three attempts within a second have failed.
    InUse,
    /// Windows wants an administrator. Answer: `AsAdministrator`, if [`Problem::can_elevate`]. Then
    /// [`Error::location`] of [`Problem::error`] is what they are needed for: the item, or the folder it goes into.
    NoPermission,
    /// The person may not replace the file that is there, and it is on a server, where no administrator of this PC can
    /// help. They may still be allowed to put another one beside it. Answer: `KeepBoth`.
    MayNotReplace,
    /// The file that would be replaced is read-only. Answer: `ChangeAnyway`.
    ReadOnly,
    /// It was deleted, by this job or by somebody else, and goes when the last who has it open closes it. Nobody can use
    /// it until then. [`Error::location`] of [`Problem::error`] says which one: the item, or what has its name in the
    /// target.
    BeingDeleted,
    /// The disk is full. **The whole job waits.** [`Problem::needs`] says how much is still to come.
    DiskFull,
    /// The connection is lost. **The whole job waits.** `TryAgain` goes on where it was.
    ConnectionLost,
    /// S3 doesn't accept the credentials. **The whole job waits.**
    SignIn,
    /// The file system can't hold a file of that size, such as FAT32 above 4 GB.
    TooLarge,
    /// The item isn't there any more.
    SourceGone,
    /// The name isn't allowed there. Answer: `Rename`.
    BadName,
    /// The name is taken and the rule was [`OnConflict::Fail`].
    NameTaken,
    /// A folder has the name of a file that is there, or the other way round. Bex never replaces one by the other.
    /// Answers: `KeepBoth`, `Rename`.
    FolderAndFile,
    /// A folder would end up inside itself, or a file would replace itself.
    IntoItself,
    /// There is no Recycle Bin there, or the item is too large for it: then the reason of [`Problem::error`] is
    /// `TooLarge`. Answer: `DeletePermanently`.
    NoRecycleBin,
    /// A link, and the target can't hold links. Following it could copy far more than was chosen.
    Link,
    /// A file that is to be moved has more than one stream of data, and the target keeps only the first one: FAT, exFAT,
    /// S3 and some servers. Answer: `GoOn` moves it without the rest.
    LosesData,
    /// Undo: the item was changed, moved or deleted since, so nothing was undone. A move to another drive: a file changed
    /// again and again while it was copied, so the original stays, beside a copy. Or something was put into a folder
    /// while it was moved, so that stays, and the folder around it.
    Changed,
    /// The item is a whole drive, share, server or bucket. Nothing deletes, moves or renames one, whoever asks.
    WholeDrive,
    /// Anything else. [`Problem::error`] has Windows' own words.
    Other,
}

/// Whether a place is a whole drive, share, server or bucket, or one of the pages with all of them, and not something in
/// it. Deleting or moving one would take everything in it.
///
/// Paths are made uniform when they are read, so this holds for every spelling, and for a letter that stands for a share
/// or a folder.
pub fn is_whole_drive(at: &Location) -> bool {
    match at {
        Location::Home | Location::ThisPc => true,
        Location::Local(path) => path.is_root(),
        Location::S3 { key, .. } => key.is_empty(),
        // The archive itself is a file in a folder, and nothing changes what is in it.
        Location::Archive { .. } => false,
    }
}

impl ProblemKind {
    /// What an error means when nothing is known about the item. `NotFound` counts as gone.
    pub(crate) fn of(error: &Error) -> Self {
        match error.reason() {
            Some(Reason::ReadOnly) => return Self::ReadOnly,
            Some(Reason::BeingDeleted) => return Self::BeingDeleted,
            Some(Reason::TooLarge) => return Self::TooLarge,
            Some(Reason::BadName) => return Self::BadName,
            _ => {}
        }
        match error.kind() {
            ErrorKind::InUse => Self::InUse,
            ErrorKind::NoSpace => Self::DiskFull,
            ErrorKind::Offline => Self::ConnectionLost,
            ErrorKind::Auth => Self::SignIn,
            ErrorKind::TooLong => Self::BadName,
            ErrorKind::AlreadyExists => Self::NameTaken,
            ErrorKind::Changed => Self::Changed,
            ErrorKind::AccessDenied => Self::NoPermission,
            ErrorKind::NotFound => Self::SourceGone,
            _ => Self::Other,
        }
    }

    /// Whether everything else would fail too, so that the whole job waits for the answer.
    pub(crate) fn stops_the_job(self) -> bool {
        matches!(self, Self::DiskFull | Self::ConnectionLost | Self::SignIn)
    }
}

/// An item that can't be done.
#[derive(Clone, Debug)]
pub struct Problem {
    /// Which sort.
    pub kind: ProblemKind,
    /// The item.
    pub at: Location,
    /// Where it was to go. For [`ProblemKind::FolderAndFile`], what is in the way.
    pub to: Option<Location>,
    /// What the system said.
    pub error: Error,
    /// The programs that have it open, or something in it. Can be empty.
    pub used_by: Vec<Program>,
    /// They were asked to close, and Bex waits for them: see [`Job::close_programs`](crate::Job::close_programs).
    pub closing: bool,
    /// Bytes the job still has to copy.
    pub needs: u64,
    /// Whether asking for an administrator can help.
    pub can_elevate: bool,
    /// The permission is missing on a server: [`Error::location`] of [`Problem::error`] is there.
    pub on_server: bool,
    /// It is a folder that was to be deleted, and everything in it is gone already. Only the empty folder stays.
    pub emptied: bool,
    /// The job is to delete it, and that is on its way: it goes by itself when the last who has it open closes it. There is
    /// nothing left to decide. `Skip` only ends the question, and the item is in [`Outcome::going`] and not skipped.
    pub goes_later: bool,
}

impl Problem {
    /// The names in [`used_by`](Self::used_by), each once.
    pub fn programs(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for program in &self.used_by {
            if !names.contains(&&*program.name) {
                names.push(&program.name);
            }
        }
        names
    }

    /// The same in a sentence: "Word", "Word and Excel", "Word, Excel and Acrobat", "Word, Excel and 2 more".
    pub fn programs_text(&self) -> Option<String> {
        Some(match self.programs().as_slice() {
            [] => return None,
            [one] => (*one).to_owned(),
            [first, second] => format!("{first} and {second}"),
            [first, second, third] => format!("{first}, {second} and {third}"),
            [first, second, rest @ ..] => format!("{first}, {second} and {} more", rest.len()),
        })
    }

    /// Whether everything that has it open can be asked to close. If one of them can't, closing the others doesn't help.
    pub fn can_close(&self) -> bool {
        self.kind == ProblemKind::InUse
            && !self.used_by.is_empty()
            && self.used_by.iter().all(|program| program.can_close)
    }

    pub(crate) fn new(kind: ProblemKind, at: Location, error: Error) -> Self {
        Self {
            kind,
            at,
            to: None,
            error,
            used_by: Vec::new(),
            closing: false,
            needs: 0,
            can_elevate: false,
            on_server: false,
            emptied: false,
            goes_later: false,
        }
    }

    /// Whether what is being deleted is what has the name in the target. The item itself is fine then, and trying again
    /// helps once the other one is gone.
    pub fn target_is_going(&self) -> bool {
        self.kind == ProblemKind::BeingDeleted
            && self.error.location().is_some_and(|which| *which != self.at)
    }
}

/// What to do about a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Replace the file that is there.
    Replace,
    /// Replace it if it is older than the new one, otherwise skip.
    ReplaceOlder,
    /// Give the new one a number.
    KeepBoth,
    /// Leave the item out.
    Skip,
    /// Do the same again.
    TryAgain,
    /// Use this name instead.
    Rename(Name),
    /// Take away the read-only attribute.
    ChangeAnyway,
    /// Yes, although something speaks against it: [`ProblemKind::LosesData`] and [`Ask::Large`].
    GoOn,
    /// Open the archive with this password.
    Password(Secret),
    /// Delete it for good. Only after the person was told that there is no bin.
    DeletePermanently,
    /// Let Windows ask for an administrator, in front of this window. One question per call: give all answers of this
    /// sort to one [`Job::answer_many`](crate::Job::answer_many).
    AsAdministrator(Owner),
}

/// How a job ended.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// It was stopped, by a person or by [`OnError::Skip`] on a full disk. What was done stays done.
    pub cancelled: bool,
    /// Files, links and folders that are done. A folder that moved in one step counts once.
    pub items: u64,
    /// Bytes that were copied.
    pub bytes: u64,
    /// Items that were found but left out.
    pub skipped: u64,
    /// Items that are deleted, and are there until the last who has them open closes them.
    pub going: Vec<Location>,
    /// How long it worked, without pauses and waiting.
    pub took: Duration,
    /// Items that could not be done, the first thousand of them.
    pub problems: Vec<Problem>,
    /// All of them.
    pub problem_count: usize,
    /// Where the chosen items are now, in the order they were given: for selecting them. Not the ones left out.
    pub results: Vec<Location>,
    /// Folders in which something changed. Views that don't watch, such as S3, refresh when they show one of them.
    pub folders: Vec<Location>,
    /// Whether it can be undone.
    pub undo: Undoable,
    /// For an undo or a redo that has done nothing, because it never can: why. The next one goes on to the step before.
    pub no_undo: Option<NoUndo>,
    /// How many files are gone for good, because they were replaced or deleted, also when nothing can be undone. An undo
    /// leaves a copy that replaced one where it is, and moves back what was moved. A folder that was deleted for good
    /// counts once.
    pub not_undoable: u64,
}

/// Why a job can't be taken back, now or later. It has a step of its own all the same, so that Ctrl+Z says this and
/// doesn't reach past it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoUndo {
    /// Everything it did was to replace so many files, and those are gone.
    Replaced(u64),
    /// It has deleted for good.
    Deleted,
    /// It was done in S3, or has taken something out of it.
    InS3,
    /// What it did couldn't be written down, for example because the disk is full.
    NotWrittenDown,
    /// It still runs, or waits. It can be cancelled, and undone when it is over.
    NotFinished,
}

/// How much of a job can be undone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Undoable {
    /// Nothing was done, or nothing of it can be undone.
    #[default]
    No,
    /// Everything but the files that were replaced or deleted for good.
    Partly,
    /// Everything.
    Yes,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_being_deleted_needs_no_administrator() {
        let refused = Error::from_windows(5);
        assert_eq!(ProblemKind::of(&refused), ProblemKind::NoPermission);
        let going = refused.with_reason(Reason::BeingDeleted);
        assert_eq!(ProblemKind::of(&going), ProblemKind::BeingDeleted);
        assert!(!ProblemKind::BeingDeleted.stops_the_job());
    }
}
