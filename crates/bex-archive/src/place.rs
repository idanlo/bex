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
pub(crate) struct Staging {
    outer: LocalPath,
    files: LocalPath,
    /// Says that somebody is still using it. When a Bex crashes the lock goes with it, and the next one takes the folder.
    lock: Option<Lock>,
    /// For the next start of Bex, in case this one is ended.
    note: Option<Note>,
    alive: Option<KeptAlive>,
}

/// How the names of lock files start.
const LOCK: &str = "in use";

impl Staging {
    /// Creates `.<name>.bex-partial` in a folder, or takes one that a crash has left.
    pub fn create(folder: &LocalPath, name: &str) -> Result<Self> {
        for number in 1..100 {
            let name = match number {
                1 => format!(".{name}.bex-partial"),
                _ => format!(".{name} ({number}).bex-partial"),
            };
            let outer = join(folder, &name)?;
            let files = join(&outer, FILES)?;
            let lock = match fs::create_dir(outer.to_path_buf()) {
                Ok(()) => match lock_new(&outer) {
                    Ok(lock) => lock,
                    Err(e) => {
                        let _ = fs::remove_dir(outer.to_path_buf());
                        return Err(e.at(&folder.clone().into()));
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => take_over(&outer),
                Err(e) => return Err(Error::from(e).at(&folder.clone().into())),
            };
            let Some(lock) = lock else {
                continue;
            };
            // From here on it is ours, and what is in it was left by a crash.
            if !delete(&files) {
                continue;
            }
            let token = lock.path.file_name().map(|name| name.display());
            let staging = Self {
                note: token.map(|token| Note::folder(&outer, &token)),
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
        // Everything while it is locked. Somebody who waits for the same folder then finds it without a lock file and
        // leaves it alone, so what is deleted here is never theirs.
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

/// Locks a folder that has no lock file: one that was just made. `None` if somebody was quicker.
fn lock_new(outer: &LocalPath) -> Result<Option<Lock>> {
    // No name comes twice. Somebody may still hold a lock file that was deleted a moment ago, and must not take the
    // next one for it.
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let name = format!(
        "{LOCK} {:x}-{:x}-{:x}",
        process::id(),
        now.unwrap_or_default().as_nanos(),
        COUNT.fetch_add(1, Relaxed)
    );
    let path = join(outer, &name)?;
    let file = File::create_new(path.to_path_buf())?;
    // Shares without locks exist. There, only its age tells that a folder was left by a crash.
    if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
        return Ok(None);
    }
    let lock = Lock { path, file };
    if lock.is_the_only_one(outer) {
        return Ok(Some(lock));
    }
    let _ = fs::remove_file(lock.path.to_path_buf());
    Ok(None)
}

/// Locks a folder that was there already. `None` if somebody uses it, or may use it.
fn take_over(outer: &LocalPath) -> Option<Lock> {
    let path = match &lock_files(outer).ok()?[..] {
        [one] => join(outer, one).ok()?,
        // Made this very moment by somebody else, or left between two steps. Only time tells.
        [] if is_older(outer, Duration::from_secs(60)) => return lock_new(outer).ok()?,
        _ => return None,
    };
    let options = File::options()
        .read(true)
        .write(true)
        .open(path.to_path_buf());
    let file = options.ok()?;
    match file.try_lock() {
        Ok(()) => {}
        // This disk knows no locks. An extraction hardly takes longer than a day.
        Err(TryLockError::Error(_)) if is_older(outer, Duration::from_secs(24 * 60 * 60)) => {}
        Err(_) => return None,
    }
    // Whoever has just finished with the folder deletes the lock file and then lets go of it. Such a one protects
    // nothing.
    let lock = Lock { path, file };
    lock.is_the_only_one(outer).then_some(lock)
}

/// An open file with a lock on it. The system takes the lock back when the process ends, however it ends.
struct Lock {
    path: LocalPath,
    file: File,
}

impl Lock {
    fn is_the_only_one(&self, outer: &LocalPath) -> bool {
        let is_ours = |name: &String| join(outer, name).is_ok_and(|path| path == self.path);
        lock_files(outer).is_ok_and(|files| files.len() == 1 && files.iter().all(is_ours))
    }
}

fn lock_files(outer: &LocalPath) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    for child in fs::read_dir(outer.to_path_buf())? {
        let name = child?.file_name().to_string_lossy().into_owned();
        if name.starts_with(LOCK) {
            files.push(name);
        }
    }
    Ok(files)
}

fn is_older(folder: &LocalPath, age: Duration) -> bool {
    fs::metadata(folder.to_path_buf())
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|changed| changed.elapsed().is_ok_and(|elapsed| elapsed > age))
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
        // However old it looks.
        let old = SystemTime::now() - Duration::from_secs(3 * 24 * 60 * 60);
        let outer = File::open(first.outer.to_path_buf());
        let _ = outer.and_then(|outer| outer.set_modified(old));
        let second = Staging::create(&folder, "a").unwrap();
        assert_eq!(names(temp.path()), [".a (2).bex-partial", ".a.bex-partial"]);
        drop(second);
        assert_eq!(names(temp.path()), [".a.bex-partial"]);
        assert_eq!(names(&first.files.to_path_buf()), ["x"]);
        drop(first);
        assert!(names(temp.path()).is_empty());
    }

    #[test]
    fn a_folder_that_is_being_deleted_is_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let folder = LocalPath::from_path(temp.path()).unwrap();
        let first = Staging::create(&folder, "a").unwrap();
        // Somebody opens the lock file, the owner finishes, and then they lock it.
        let lock = first.lock.as_ref().unwrap().path.to_path_buf();
        let theirs = File::open(&lock).unwrap();
        fs::remove_file(&lock).unwrap();
        assert!(matches!(theirs.try_lock(), Err(TryLockError::WouldBlock)));
        // The lock file is missing, but the folder was just changed.
        assert!(take_over(&first.outer).is_none());
        drop(first);
        assert!(names(temp.path()).is_empty());
    }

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
