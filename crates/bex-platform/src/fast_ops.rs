//! Moves and copies that Windows does in one call.

use std::{
    fs::File,
    hash::{BuildHasher, Hasher, RandomState},
    io::Read as _,
    ops::ControlFlow,
};

use bex_core::{
    entry::Entry,
    error::{Error, ErrorKind, Result},
    job::JobCtl,
    name::{Name, NameRef},
    path::LocalPath,
};

use crate::Owner;

/// A program that has something open which Bex wants to change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// For people, as Windows gives it: "Microsoft PowerPoint".
    pub name: String,
    /// Its process. One program can have several.
    pub id: u32,
    /// Whether it can be asked to close. Not a service, a part of Windows, Bex itself, a program of somebody else or with
    /// more rights than Bex, nor one without a window.
    pub can_close: bool,
    /// What it has open: the file, or something in the folder.
    pub holds: LocalPath,
}

/// How the name of a file ends while its content is written: `report.pdf.k3x90a1b.bex-partial`.
///
/// A folder view can leave out names that end like this. On Windows such a file deletes itself while its content is
/// written, when Bex is killed or the connection is lost. Not in the moment after Windows has made it, and not between
/// its last byte and its real name, which are several trips to a server: a Bex that was killed while it replaced
/// thousands of small files left one to six. They are written down in the data folder, and the next start of Bex deletes
/// them, see [`crate::unfinished`].
///
/// The name proves nothing. A person can call a file so, and another Bex can be writing one. Never delete by it.
pub const PARTIAL_SUFFIX: &str = ".bex-partial";

/// A name for the content of `name` until it is complete.
///
/// Another one with every call: two copies that wrote into one file would each finish with the other's content. And
/// short, because the names of two long files can differ in their last signs only, and some servers stop before 255.
pub fn partial_name(name: NameRef<'_>) -> Name {
    const SIGNS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let name = name.display();
    let mut end = name.len().min(100);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let mut text = format!("{}.", &name[..end]);
    // The standard library makes a new random number for each of these.
    let mut number = RandomState::new().build_hasher().finish();
    for _ in 0..8 {
        text.push(SIGNS[(number % 36) as usize].into());
        number /= 36;
    }
    text.push_str(PARTIAL_SUFFIX);
    NameRef::new(&text).to_name()
}

/// Where the content of `to` goes until it is complete: beside it, under a [`partial_name`].
pub(crate) fn partial_of(to: &LocalPath) -> Result<LocalPath> {
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(Error::other("a drive can't be written like a file"));
    };
    folder
        .join(&partial_name(name))
        .ok_or_else(|| ErrorKind::NotFound.into())
}

/// The quick ways to rename and copy files on disks and shares (windows-shell.md, section 8).
///
/// The operations engine uses it for what the `Backend` interface has no words for: Windows' own copy, links, whether
/// two paths are one file, who has a file open.
///
/// Everything here blocks. Nothing here follows a link that is the item itself.
pub trait FastOps: Send + Sync {
    /// Renames or moves within a volume in one step. Blocks.
    ///
    /// `AlreadyExists` if the target exists and `replace` is false. `Unsupported` if it is on another volume.
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()>;

    /// Copies one file with its times, attributes and streams. Blocks.
    ///
    /// `progress` gets the bytes copied so far. Pausing and cancelling through `job` work within the file.
    ///
    /// The content never stands under the name of `to` before it is complete, or it deletes itself: a copy that did not
    /// finish leaves nothing there, also when Bex is killed or a connection is lost. Killed in the wrong moment, a file
    /// without content can stay until the next start of Bex ([`crate::unfinished`]).
    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()>;

    /// [`copy`](Self::copy) for a caller that knows the file from a listing, which saves asking for it once more.
    ///
    /// With `replace`, the old file stays complete until the new one is, also when this fails.
    fn copy_known(
        &self,
        from: &LocalPath,
        known: &Entry,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let _ = known;
        self.copy(from, to, replace, job, progress)
    }

    /// Makes the same symbolic link or junction somewhere else. What it leads to is not touched, and not looked at.
    ///
    /// `AccessDenied` for symbolic links when Windows wants an administrator or its developer mode for that.
    fn copy_link(&self, from: &LocalPath, to: &LocalPath) -> Result<()> {
        let _ = (from, to);
        Err(Error::unsupported())
    }

    /// Whether the item is a link or junction right now. Asked before going into a folder that will be emptied, since
    /// the listing it comes from may be minutes old.
    fn is_link(&self, path: &LocalPath) -> Result<bool> {
        let _ = path;
        Err(Error::unsupported())
    }

    /// Fails like [`delete`](Self::delete) would for want of permission, and deletes nothing. For a folder, before what
    /// is in it goes one by one.
    fn may_delete(&self, path: &LocalPath) -> Result<()> {
        let _ = path;
        Ok(())
    }

    /// Deletes one file, link or empty folder for good, also a read-only one. A link goes, what it leads to stays.
    ///
    /// `InUse` means that nothing has happened: the file is as it was, and stays when the other program closes it. What was
    /// deleted by somebody else, and is still there, is [`Reason::BeingDeleted`](bex_core::error::Reason::BeingDeleted).
    fn delete(&self, path: &LocalPath) -> Result<()> {
        let _ = path;
        Err(Error::unsupported())
    }

    /// Deletes a file of which `copy` was just made: the last step of a move to another volume. The copy gets the date
    /// on which the original was created, because after a move it is still the same file.
    ///
    /// The date of the copy says that it was made of this file. On a disk or server that doesn't keep dates the content
    /// of both is compared, which `job` can pause and cancel.
    ///
    /// `Changed` if the copy isn't there in full, or isn't one of what the file is now. `AlreadyExists` if the two are one
    /// file with two paths. Then nothing is deleted.
    fn delete_original(
        &self,
        path: &LocalPath,
        known: &Entry,
        copy: &LocalPath,
        job: &JobCtl,
    ) -> Result<()> {
        let _ = (path, known, copy, job);
        Err(Error::unsupported())
    }

    /// Whether the files in a folder can have more than one stream of data. FAT, exFAT and some servers drop all but the
    /// first one without a word.
    fn keeps_streams(&self, folder: &LocalPath) -> Result<bool> {
        let _ = folder;
        Ok(true)
    }

    /// Whether a file has more data than its content. The mark of the web doesn't count.
    fn has_streams(&self, path: &LocalPath) -> Result<bool> {
        let _ = path;
        Ok(false)
    }

    /// Whether two paths lead to one item: through links, a mapped letter, a substituted drive, or because one server
    /// has two names. Both have to exist. Two hard links to one file are two items.
    fn is_same(&self, a: &LocalPath, b: &LocalPath) -> Result<bool> {
        let _ = (a, b);
        Err(Error::unsupported())
    }

    /// Whether `place` is `folder` or anywhere below it, found out as in [`is_same`](Self::is_same).
    fn is_inside(&self, place: &LocalPath, folder: &LocalPath) -> Result<bool> {
        let _ = (place, folder);
        Err(Error::unsupported())
    }

    /// The programs of this PC that have a file open, or anything in a folder. Empty if nobody knows, as for a file on a
    /// server that somebody else has open. A folder is searched for up to two seconds.
    fn used_by(&self, path: &LocalPath) -> Vec<Program> {
        let _ = path;
        Vec::new()
    }

    /// Whether a program still has open what it had.
    fn still_uses(&self, program: &Program) -> bool {
        let _ = program;
        false
    }

    /// Asks programs to close, as a click on the X of their windows does, so that each can ask about unsaved work itself.
    /// Never ends one by force. Those with [`can_close`](Program::can_close) false are left alone.
    ///
    /// Blocks until all have let go of what they held, for 20 seconds at most or until `goes_on` says no. Returns whether
    /// they have.
    fn close_programs(&self, programs: &[Program], goes_on: &dyn Fn() -> bool) -> bool {
        let _ = (programs, goes_on);
        false
    }

    /// Whether something is on a server, by its path alone. What may be done there is for the server to say, and becoming
    /// an administrator of this PC doesn't change it.
    fn is_on_server(&self, path: &LocalPath) -> bool {
        path.is_unc()
    }

    /// Whether the person may put a file into a folder. Asks, and writes nothing.
    fn may_add_to(&self, folder: &LocalPath) -> bool {
        let _ = folder;
        true
    }

    /// Does what needs an administrator, after Windows has asked for one. One question for all tasks.
    ///
    /// `Err` with kind `Cancelled` if the person said no. Otherwise one result per task: `Ok` only for what was done with
    /// everything in it. `AccessDenied` is also what Windows didn't get to, because its question got no answer or because
    /// something failed before.
    fn as_administrator(&self, owner: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
        let _ = (owner, tasks);
        Err(Error::unsupported())
    }
}

/// Something for [`FastOps::as_administrator`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdminTask {
    /// Copies an item with everything in it.
    Copy {
        /// What.
        from: LocalPath,
        /// The folder it goes into.
        into: LocalPath,
        /// Its name there.
        name: Name,
        /// Replace a file that has the name. Otherwise that is `AlreadyExists`.
        replace: bool,
    },
    /// Moves or renames an item.
    Move {
        /// What.
        from: LocalPath,
        /// The folder it goes into.
        into: LocalPath,
        /// Its name there.
        name: Name,
        /// Replace a file that has the name. Otherwise that is `AlreadyExists`.
        replace: bool,
    },
    /// Deletes an item for good, with everything in it.
    Delete(LocalPath),
    /// Makes an empty folder.
    NewFolder {
        /// Where.
        into: LocalPath,
        /// Its name.
        name: Name,
    },
    /// Makes an empty file.
    NewFile {
        /// Where.
        into: LocalPath,
        /// Its name.
        name: Name,
    },
}

impl AdminTask {
    /// Whether this would delete or move a whole drive or share.
    pub fn takes_whole_drive(&self) -> bool {
        match self {
            Self::Move { from, .. } | Self::Delete(from) => from.is_root(),
            Self::Copy { .. } | Self::NewFolder { .. } | Self::NewFile { .. } => false,
        }
    }
}

/// Whether the date of a copy says that it was made of the file as it is now, or as the listing `known` had it.
///
/// `None` if the dates don't tell, and only the content can. FAT keeps every other second, and some servers whole ones, so
/// a date that is nearly right counts only for a file that nobody has touched since the listing.
pub(crate) fn is_copy_of(copy: &Entry, now: &Entry, known: &Entry) -> Option<bool> {
    let is = |entry: &Entry| (entry.size, entry.modified);
    if copy.size != now.size {
        return Some(false);
    }
    if !copy.modified.is_known() {
        return None;
    }
    let apart = copy.modified.filetime().abs_diff(now.modified.filetime());
    let is_near = is(now) == is(known) && apart <= 2 * 10_000_000;
    (copy.modified == now.modified || is_near).then_some(true)
}

/// Reads both files, until they differ.
pub(crate) fn have_same_content(a: &LocalPath, b: &LocalPath, job: &JobCtl) -> Result<bool> {
    const CHUNK: u64 = 1 << 20;
    let (mut a, mut b) = (File::open(a.to_path_buf())?, File::open(b.to_path_buf())?);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    loop {
        job.checkpoint()?;
        for (file, chunk) in [(&mut a, &mut left), (&mut b, &mut right)] {
            chunk.clear();
            file.take(CHUNK).read_to_end(chunk)?;
        }
        if left != right {
            return Ok(false);
        }
        if left.is_empty() {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use bex_core::entry::Time;

    use super::*;

    #[test]
    fn a_partial_name_is_short_and_never_the_same() {
        let long = "ä".repeat(250);
        for name in [
            "report.pdf",
            &long,
            "🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂",
        ] {
            let names: std::collections::HashSet<_> = (0..1000)
                .map(|_| partial_name(NameRef::new(name)))
                .collect();
            assert_eq!(names.len(), 1000);
            for made in names {
                let made = made.display().into_owned();
                assert!(
                    made.len() <= 121 && made.ends_with(PARTIAL_SUFFIX),
                    "{made}"
                );
                assert_eq!(NameRef::new(&made).problem(), None);
                let start = &made[..made.len() - PARTIAL_SUFFIX.len() - 9];
                assert!(name.starts_with(start) && !start.is_empty());
            }
        }
    }

    #[test]
    fn what_the_date_of_a_copy_says() {
        let file = |size, seconds: i64| Entry {
            modified: Time::from_unix(seconds, 0),
            ..Entry::file("a", size)
        };
        let (known, now) = (file(5, 1000), file(5, 1000));
        let is = |copy: Entry, now: &Entry| is_copy_of(&copy, now, &known);
        assert_eq!(is(file(5, 1000), &now), Some(true));
        assert_eq!(is(file(4, 1000), &now), Some(false));
        assert_eq!(is(file(5, 1002), &now), Some(true), "FAT rounds up");
        assert_eq!(is(file(5, 1003), &now), None);
        // Saved since the listing. A copy of the old content is not enough, whatever its size.
        assert_eq!(is(file(5, 1000), &file(5, 1001)), None);
        assert_eq!(is(file(5, 1001), &file(5, 1001)), Some(true));
        let undated = Entry::file("a", 5);
        assert_eq!(is_copy_of(&undated, &undated, &undated), None);
    }
}
