//! The last step of an extraction: from a hidden folder to where the files belong.
//!
//! Until then nothing is visible, so cancelling or failing means deleting one folder.

use std::{
    collections::HashMap,
    fs::{self, File, Metadata, TryLockError},
    io,
    path::Path,
    process,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bex_core::{
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Result},
    name::Name,
    path::LocalPath,
};
use bex_platform::{
    give_way::give_way,
    legacy::{move_new, set_hidden},
    unfinished::{self, FILES, KeptAlive, Note},
};

use crate::{
    names::numbered,
    options::{Ask, Conflict, Resolution},
    problem::{Problems, Why},
};

/// A hidden folder next to where the files will go, so that moving them is one step. Deleted when this is dropped.
///
/// It is always one that this extraction made itself. A folder that is there already is somebody's: of another
/// extraction, of a person who has found one and works in it, or simply one with such a name. What a Bex that was ended
/// has left is written down, and the next start deletes it ([`unfinished`]).
pub(crate) struct Staging {
    outer: LocalPath,
    files: LocalPath,
    /// Says that somebody is still using it, to the start of another Bex and to versions before 0.1.5, which take over a
    /// folder without one.
    lock: Option<Lock>,
    /// For the next start of Bex, in case this one is ended.
    note: Option<Note>,
    alive: Option<KeptAlive>,
}

/// How the names of lock files start. Versions before 0.1.5 look for it.
const LOCK: &str = "in use";

impl Staging {
    /// Makes `.<name>.bex-partial` in a folder, or `.<name> (2).bex-partial` and so on if there is one.
    pub fn create(folder: &LocalPath, name: &str) -> Result<Self> {
        let mut denied = 0;
        for number in 1..100 {
            let name = match number {
                1 => format!(".{name}.bex-partial"),
                _ => format!(".{name} ({number}).bex-partial"),
            };
            let outer = join(folder, &name)?;
            let files = join(&outer, FILES)?;
            let token = lock_name();
            // Before there is anything to forget.
            let note = Note::folder(&outer, &token);
            if let Err(e) = fs::create_dir(outer.to_path_buf()) {
                let e = Error::from(e);
                match e.kind() {
                    ErrorKind::AlreadyExists => continue,
                    // Windows also says this about a name whose folder is being deleted at this very moment, by an
                    // extraction that has just finished. If the person may not make folders here, all names are refused.
                    ErrorKind::AccessDenied if denied < 5 => {
                        denied += u32::from(!is_taken(&outer));
                        continue;
                    }
                    _ => {
                        note.end(&e);
                        return Err(e.at(&folder.clone().into()));
                    }
                }
            }
            let lock = match Lock::new(&outer, &token) {
                Ok(Some(lock)) => lock,
                Ok(None) => continue,
                Err(e) => {
                    if fs::remove_dir(outer.to_path_buf()).is_err() {
                        note.leave();
                    }
                    return Err(e.at(&folder.clone().into()));
                }
            };
            let staging = Self {
                note: Some(note),
                alive: Some(KeptAlive::new(&lock.file)),
                outer,
                files,
                lock: Some(lock),
            };
            fs::create_dir(staging.files.to_path_buf())?;
            if let Err(e) = set_hidden(&staging.outer, true) {
                log::debug!("the folder for a running extraction stays visible: {e}");
            }
            return Ok(staging);
        }
        Err(ErrorKind::AlreadyExists.into())
    }

    /// Where the files go.
    pub fn files(&self) -> &LocalPath {
        &self.files
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Everything while it is locked, so that nobody else takes it for a leftover meanwhile.
        let is_empty = delete(&self.files);
        self.alive = None;
        if let Some(lock) = self.lock.take() {
            let _ = fs::remove_file(lock.path.to_path_buf());
        }
        let outer = self.outer.to_path_buf();
        let mut is_gone = is_empty;
        if is_empty && let Err(e) = patiently(|| Ok(fs::remove_dir(&outer)?)) {
            log::warn!("the folder of an extraction could not be deleted: {e}");
            is_gone = unfinished::is_gone(&e);
        }
        if !is_gone && let Some(note) = self.note.take() {
            note.leave();
        }
    }
}

/// No name comes twice, so the next start knows a folder by it.
fn lock_name() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    format!(
        "{LOCK} {:x}-{:x}-{:x}",
        process::id(),
        now.unwrap_or_default().as_nanos(),
        COUNT.fetch_add(1, Relaxed)
    )
}

/// Whether there is something with this name, even if it can't be looked at.
fn is_taken(path: &LocalPath) -> bool {
    !fs::symlink_metadata(path.to_path_buf()).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// An open file with a lock on it. The system takes the lock back when the process ends, however it ends.
struct Lock {
    path: LocalPath,
    file: File,
}

impl Lock {
    /// Locks a folder that was just made. `None` if somebody was quicker: a Bex before 0.1.5 locks any file of this kind
    /// that it finds unlocked, and then deletes what is in the folder.
    fn new(outer: &LocalPath, name: &str) -> Result<Option<Self>> {
        let path = join(outer, name)?;
        let file = File::create_new(path.to_path_buf())?;
        // Shares without locks exist. There the next start leaves everything where it is.
        let is_theirs = matches!(file.try_lock(), Err(TryLockError::WouldBlock));
        Ok((!is_theirs).then_some(Self { path, file }))
    }
}

/// Deletes a folder with everything in it. Defender or the search indexer may still be looking at files that were just
/// written. Says whether it is gone.
fn delete(folder: &LocalPath) -> bool {
    let path = folder.to_path_buf();
    let deleted = patiently(|| match fs::remove_dir_all(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => Ok(other?),
    });
    if let Err(e) = &deleted {
        log::warn!("the files of an unfinished extraction could not be deleted: {e}");
    }
    deleted.is_ok()
}

fn join(folder: &LocalPath, name: &str) -> Result<LocalPath> {
    folder.join(name).ok_or_else(|| ErrorKind::TooLong.into())
}

/// Tries for about two seconds while somebody else has the file open.
fn patiently<T>(mut step: impl FnMut() -> Result<T>) -> Result<T> {
    let mut wait = Duration::from_millis(10);
    loop {
        match step() {
            Err(e) if is_busy(&e) && wait < Duration::from_secs(1) => {
                thread::sleep(wait);
                wait *= 2;
            }
            done => return done,
        }
    }
}

/// Windows says "access denied" for a folder in which somebody has a file open.
fn is_busy(e: &Error) -> bool {
    // ERROR_DIR_NOT_EMPTY: files that are being deleted are still there until the last one closes them.
    matches!(e.kind(), ErrorKind::AccessDenied | ErrorKind::InUse) || e.code() == Some(145)
}

/// What the disk says about a file, for showing it next to another one.
pub(crate) fn entry_of(name: &str, metadata: &Metadata) -> Entry {
    let modified = metadata.modified().map_or(Time::UNKNOWN, Time::from);
    #[cfg(windows)]
    let attrs = {
        use std::os::windows::fs::MetadataExt;
        Attrs::from_windows(metadata.file_attributes(), 0)
    };
    #[cfg(not(windows))]
    let attrs = Attrs::empty();
    let entry = if metadata.is_dir() {
        Entry::folder(Name::from(name))
    } else {
        Entry::file(Name::from(name), metadata.len())
    };
    Entry {
        modified,
        attrs: entry.attrs | attrs,
        ..entry
    }
}

/// What the person wants for things that are in the way, by the path that is taken.
#[derive(Default)]
pub(crate) struct Decisions(HashMap<LocalPath, Resolution>);

impl Decisions {
    /// Asks about everything that hasn't been decided yet, at once. `Cancelled` if the answer is "never mind".
    pub fn ask(&mut self, conflicts: Vec<Conflict>, ask: &dyn Ask) -> Result<()> {
        if conflicts.is_empty() {
            return Ok(());
        }
        let answers = ask.conflicts(&conflicts).ok_or_else(Error::cancelled)?;
        // Skipping is what loses nothing, if there are too few answers.
        let answers = answers
            .into_iter()
            .chain(std::iter::repeat(Resolution::Skip));
        for (conflict, answer) in conflicts.into_iter().zip(answers) {
            let both_files =
                !conflict.new.kind.is_container() && !conflict.existing.kind.is_container();
            // A file can't take the place of a folder without deleting what is in the folder.
            let answer = match answer {
                Resolution::Replace if !both_files => Resolution::KeepBoth,
                answer => answer,
            };
            self.0.insert(conflict.path, answer);
        }
        Ok(())
    }

    pub fn get(&self, path: &LocalPath) -> Option<Resolution> {
        self.0.get(path).copied()
    }
}

/// What came of it.
#[derive(Default)]
pub(crate) struct Placed {
    pub created: Vec<LocalPath>,
    pub replaced: Vec<LocalPath>,
    pub problems: Problems,
}

/// Moves a folder to a place where nothing is yet.
pub(crate) fn place_folder(from: &LocalPath, to: LocalPath, placed: &mut Placed) -> Result<()> {
    match patiently(|| move_new(from, &to)) {
        Ok(()) => {
            placed.created.push(to);
            Ok(())
        }
        Err(e) if is_busy(&e) => {
            // Somebody has a file in it open, which holds the folder but not the other files.
            fs::create_dir(to.to_path_buf()).map_err(|e| Error::from(e).at(&to.clone().into()))?;
            placed.created.push(to.clone());
            let mut inside = Placed::default();
            merge(from, &to, &Decisions::default(), &mut inside)?;
            placed.problems.extend(inside.problems);
            Ok(())
        }
        Err(e) => Err(e.at(&to.into())),
    }
}

/// Finds what is in the way of the files in `from` when they go to `to`. Folders on both sides are merged.
pub(crate) fn find_conflicts(
    from: &LocalPath,
    to: &LocalPath,
    known: &Decisions,
    found: &mut Vec<Conflict>,
) -> Result<()> {
    for (name, metadata) in children(from)? {
        let target = join(to, &name)?;
        let Ok(existing) = fs::symlink_metadata(target.to_path_buf()) else {
            continue; // nothing there, or nothing we can see; moving will tell
        };
        if metadata.is_dir() && existing.is_dir() {
            find_conflicts(&join(from, &name)?, &target, known, found)?;
        } else if known.get(&target).is_none() {
            found.push(Conflict {
                path: target,
                new: entry_of(&name, &metadata),
                existing: entry_of(&name, &existing),
            });
        }
    }
    Ok(())
}

/// The names come from us, so they are text.
fn children(folder: &LocalPath) -> Result<Vec<(String, Metadata)>> {
    let mut all = Vec::new();
    for child in fs::read_dir(folder.to_path_buf())? {
        let child = child?;
        all.push((
            child.file_name().to_string_lossy().into_owned(),
            child.metadata()?,
        ));
    }
    // The order in which things are created is the one in which they are reported.
    all.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(all)
}

/// Moves the contents of a folder into another one that exists. What can't be moved becomes a problem, because the
/// rest is there already.
pub(crate) fn merge(
    from: &LocalPath,
    to: &LocalPath,
    decisions: &Decisions,
    placed: &mut Placed,
) -> Result<()> {
    for (name, metadata) in children(from)? {
        let source = join(from, &name)?;
        let target = join(to, &name)?;
        if let Err(e) = move_one(&source, &metadata, &target, &name, decisions, placed) {
            let path = target.display().into_owned();
            placed.problems.add(path, Why::Failed(e));
        }
    }
    Ok(())
}

fn move_one(
    source: &LocalPath,
    metadata: &Metadata,
    target: &LocalPath,
    name: &str,
    decisions: &Decisions,
    placed: &mut Placed,
) -> Result<()> {
    if metadata.is_dir() && is_folder(&target.to_path_buf()) {
        return merge(source, target, decisions, placed);
    }
    if metadata.is_dir() {
        match place_folder(source, target.clone(), placed) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            other => return other,
        }
    } else {
        match patiently(|| move_new(source, target)) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Ok(()) => {
                placed.created.push(target.clone());
                return Ok(());
            }
            other => return other,
        }
    }
    // Something came there after the last question. Then nothing is lost by keeping both.
    match decisions.get(target).unwrap_or(Resolution::KeepBoth) {
        Resolution::Skip => Ok(()),
        Resolution::Replace => {
            patiently(|| replace(&source.to_path_buf(), &target.to_path_buf()))?;
            placed.replaced.push(target.clone());
            Ok(())
        }
        Resolution::KeepBoth => {
            let folder = target.parent().ok_or(ErrorKind::NotFound)?;
            for number in 2..10_000 {
                let other = join(&folder, &numbered(name, number))?;
                match patiently(|| move_new(source, &other)) {
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    Ok(()) => {
                        placed.created.push(other);
                        return Ok(());
                    }
                    other => return other,
                }
            }
            Err(ErrorKind::AlreadyExists.into())
        }
    }
}

/// Puts a file in the place of another one. The person said so, and saw what is there: a read-only file is no exception,
/// but Windows makes one.
fn replace(new: &Path, old: &Path) -> Result<()> {
    let protected = fs::metadata(old).map(|m| m.permissions());
    let protected = protected.ok().filter(|p| cfg!(windows) && p.readonly());
    if let Some(permissions) = &protected {
        let mut open = permissions.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        // about Unix, where this would let everybody write
        open.set_readonly(false);
        fs::set_permissions(old, open)?;
    }
    // A preview of ours may have it open. On a share that is in the way.
    let done = fs::rename(new, old).or_else(|_| give_way(|_| fs::rename(new, old)));
    if let (Err(_), Some(permissions)) = (&done, protected) {
        let _ = fs::set_permissions(old, permissions);
    }
    Ok(done?)
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        let folder = LocalPath::from_path(folder).unwrap();
        let children = children(&folder).unwrap();
        children.into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn a_folder_in_use_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = LocalPath::from_path(temp.path()).unwrap();
        let first = Staging::create(&folder, "a").unwrap();
        fs::write(first.files.to_path_buf().join("x"), "first").unwrap();
        let second = Staging::create(&folder, "a").unwrap();
        assert_eq!(names(temp.path()), [".a (2).bex-partial", ".a.bex-partial"]);
        drop(second);
        assert_eq!(names(temp.path()), [".a.bex-partial"]);
        assert_eq!(names(&first.files.to_path_buf()), ["x"]);
        drop(first);
        assert!(names(temp.path()).is_empty());
    }

    /// A person may have found the folder of an extraction that was ended, and changed a document in it.
    #[test]
    fn a_folder_that_is_there_already_is_never_taken_over() {
        for (lock, days) in [(None, 0), (None, 3), (Some("in use 1"), 0), (Some(LOCK), 3)] {
            let temp = tempfile::tempdir().unwrap();
            let folder = LocalPath::from_path(temp.path()).unwrap();
            let theirs = temp.path().join(".a.bex-partial");
            fs::create_dir_all(theirs.join(FILES)).unwrap();
            let mine = theirs.join(FILES).join("mine.doc");
            fs::write(&mine, "my work").unwrap();
            if let Some(lock) = lock {
                fs::write(theirs.join(lock), "").unwrap();
            }
            let old = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            let _ = File::open(&theirs).and_then(|theirs| theirs.set_modified(old));
            let staging = Staging::create(&folder, "a").unwrap();
            assert_eq!(names(temp.path()), [".a (2).bex-partial", ".a.bex-partial"]);
            drop(staging);
            assert_eq!(names(temp.path()), [".a.bex-partial"]);
            assert_eq!(
                fs::read_to_string(&mine).unwrap(),
                "my work",
                "{lock:?} {days}"
            );
        }
    }

    /// Two windows, or two PCs on one share, that extract the same archive.
    #[test]
    fn many_at_the_same_moment() {
        let temp = tempfile::tempdir().unwrap();
        let folder = LocalPath::from_path(temp.path()).unwrap();
        thread::scope(|scope| {
            for thread in 0..8 {
                let folder = &folder;
                scope.spawn(move || {
                    for round in 0..50 {
                        let staging = Staging::create(folder, "a").unwrap();
                        let file = staging.files().to_path_buf().join("x");
                        let text = format!("{thread} {round}");
                        // Fails if somebody else is in the same folder.
                        let mut new = File::create_new(&file).unwrap();
                        io::Write::write_all(&mut new, text.as_bytes()).unwrap();
                        thread::yield_now();
                        assert_eq!(fs::read_to_string(&file).unwrap(), text);
                    }
                });
            }
        });
        assert!(names(temp.path()).is_empty(), "{:?}", names(temp.path()));
    }
}
