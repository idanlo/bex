//! What can be asked for, and what Bex asks back.

use std::sync::Arc;

use bex_core::{entry::Entry, path::LocalPath};
use bex_platform::Secret;

use crate::{names::Encoding, problem::Problem, zone::ZonePolicy};

/// Where extracted files go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// Into a folder with the archive's name: "Extract to “name\”". If the archive holds a single folder of that very
    /// name, there is no second level.
    #[default]
    Folder,
    /// Straight into the destination, exactly as they are in the archive: "Extract here", and copying out of an
    /// archive.
    Here,
}

/// How to extract. `ExtractOptions::default()` is what the Extract button does.
#[derive(Clone, Debug, Default)]
pub struct ExtractOptions {
    /// Where the files go.
    pub layout: Layout,
    /// Only these files and folders, as in [`Location::Archive::inner`](bex_core::Location). Each arrives under its own
    /// name, without the folders above it. Empty means everything.
    pub only: Vec<Arc<str>>,
    /// How names are written that don't say it. `None` guesses.
    pub encoding: Option<Encoding>,
    /// Tried before asking for one.
    pub password: Option<Secret>,
    /// Which files get the archive's Mark of the Web, if it has one. All of them unless you say otherwise.
    pub zone: ZonePolicy,
    /// How many files are written at the same time. `None` is right unless you are measuring.
    pub threads: Option<usize>,
}

/// Something is already where an extracted file or folder should go.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    /// The place that is taken.
    pub path: LocalPath,
    /// What comes from the archive.
    pub new: Entry,
    /// What is there.
    pub existing: Entry,
}

/// What to do about a [`Conflict`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Put the new file in place of the old one, also if that is read-only: [`Conflict::existing`] tells, for the
    /// question. If one of the two is a folder, this keeps both.
    Replace,
    /// Leave the new one out.
    Skip,
    /// Give the new one another name: `report (2).pdf`.
    KeepBoth,
}

/// Questions that come up during an extraction. Called on the thread that extracts, which waits for the answer, so an
/// implementation shows something in the UI and blocks until there is one.
///
/// Nothing is visible in the destination before the last question is answered, and `None` or `false` leaves nothing
/// behind. All questions come before the work starts where the list of files is known at the start. What a packed tar
/// (`tar.gz`) holds turns out on the way, so [`large`](Self::large) can come in the middle of it, and
/// [`conflicts`](Self::conflicts) after unpacking. A single packed file (`data.json.gz`) can ask `large` on the way too.
pub trait Ask: Send + Sync {
    /// The archive needs a password. `wrong` if the last one didn't open it. `None` cancels.
    fn password(&self, archive: &str, wrong: bool) -> Option<Secret>;

    /// All places that are taken, in one question. One answer for each, in the same order. `None` cancels, and the
    /// destination stays as it was.
    fn conflicts(&self, conflicts: &[Conflict]) -> Option<Vec<Resolution>>;

    /// The archive unpacks to more than 200 times its size, and more than 1 GB. That is what an archive made to fill
    /// the disk looks like, or a log file. `false` cancels.
    fn large(&self, unpacked: u64, packed: u64) -> bool;
}

/// Answers that are known before anybody asks: for programs without a person in front of them.
#[derive(Clone, Debug, Default)]
pub struct Answers {
    /// The password, tried once.
    pub password: Option<Secret>,
    /// The same for all conflicts. `None` cancels at the first one.
    pub conflicts: Option<Resolution>,
    /// Whether to go on with an archive that unpacks to very much.
    pub large: bool,
}

impl Ask for Answers {
    fn password(&self, _: &str, wrong: bool) -> Option<Secret> {
        self.password.clone().filter(|_| !wrong)
    }

    fn conflicts(&self, conflicts: &[Conflict]) -> Option<Vec<Resolution>> {
        Some(vec![self.conflicts?; conflicts.len()])
    }

    fn large(&self, _: u64, _: u64) -> bool {
        self.large
    }
}

/// What an extraction did.
#[derive(Clone, Debug, Default)]
pub struct Summary {
    /// What is new on the disk, for selecting it and for undoing. A new folder stands for everything in it.
    pub created: Vec<LocalPath>,
    /// Files that took the place of others.
    pub replaced: Vec<LocalPath>,
    /// Files that were extracted.
    pub files: u64,
    /// Files that should have been extracted: "212 of 230 files could be extracted". Without the ones the person chose
    /// to skip.
    pub wanted: u64,
    /// Unpacked bytes.
    pub bytes: u64,
    /// Files that are missing, and why. At most 10,000.
    pub problems: Vec<Problem>,
    /// Problems beyond those.
    pub more_problems: u64,
    /// How the names were read that don't say it. `None` if there were none.
    pub encoding: Option<Encoding>,
}
