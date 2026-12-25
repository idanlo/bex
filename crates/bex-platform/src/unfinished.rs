//! What a Bex that was ended by force left half done, and how the next one finds it.
//!
//! Mostly Windows deletes a file that is still being written when the process goes. There are moments when it can't: just
//! after the file was made, and between its last byte and its real name. A folder with half an extraction in it can't
//! delete itself at all. So Bex writes down, in its own data folder, the exact path of each such file *before* it makes
//! it, and strikes it out when the file has its name or is gone. What was not struck out when a process ended is looked
//! at by the next start of Bex.
//!
//! # What may be deleted
//!
//! A name proves nothing, so nothing ever looks for files by their name, and being written down is not enough either: the
//! file itself has to be what Bex left there. It is opened so that nobody else has it open, looked at through that handle, and
//! deleted through the same handle. See [`verdict`] and [`tidy_folder`]. In any doubt it stays.
//!
//! Each process has a list of its own and keeps it locked, so a list that can be opened belongs to nobody who runs.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    hash::{BuildHasher, Hasher, RandomState},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use bex_core::{
    entry::Time,
    error::{Error, ErrorKind, Result},
    path::LocalPath,
};
use parking_lot::Mutex;

use crate::fast_ops::{PARTIAL_SUFFIX, partial_of};

/// How the names of the lists end.
const LIST: &str = ".list";

/// A list that is longer is written anew with only what is open. One line is some 200 bytes, and two belong to each file.
const LONG: u64 = 1 << 20;

/// Up to this size Bex reads a file to see whether there is anything but zeros in it.
const READ: u64 = 1 << 20;

/// So far apart two clocks, or two disks that keep the same date, may be.
const CLOSE: Duration = Duration::from_secs(5);

/// How often [`KeptAlive`] says that somebody is still at work, and how much later than that a file in there may be.
const BEAT: Duration = Duration::from_secs(1);
const AFTER_BEAT: Duration = Duration::from_secs(3);

/// A server that doesn't come back within this time is given up. What is there stays.
const GIVE_UP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

static LINES: Mutex<Option<Lines>> = Mutex::new(None);

/// Where the lists are kept. Touches no disk: a list is made with the first file. Without this call nothing is written
/// down, and nothing is ever tidied up. Quick.
pub fn keep_in(folder: PathBuf) {
    *LINES.lock() = Some(Lines {
        folder,
        file: None,
        open: HashMap::new(),
        next: 0,
        length: 0,
    });
}

/// What is known about something before it is made.
#[derive(Clone, Debug, PartialEq)]
struct Left {
    kind: Kind,
    /// Of the complete file.
    size: u64,
    /// The date of the complete file.
    modified: Time,
    /// When it was first written down, which is right before it is made.
    noted: Time,
    path: LocalPath,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    /// A file under a [`partial_name`](crate::partial_name), which no two files share.
    Partial,
    /// A file under the name it will keep.
    OwnName,
    /// A folder for an extraction, and the name of the file in it that is locked while Bex works there. No two folders
    /// share that name.
    Folder(String),
}

struct Lines {
    folder: PathBuf,
    file: Option<File>,
    /// The lines that are not struck out.
    open: HashMap<u64, Vec<u8>>,
    next: u64,
    length: u64,
}

/// Something that is written down. Dropping it strikes it out.
#[derive(Debug)]
#[must_use = "it is struck out when this is dropped"]
pub struct Note(Option<(u64, Time)>);

impl Note {
    /// For a file with a [`partial_name`](crate::partial_name). `size` and `modified` are what it will have.
    pub fn partial(path: &LocalPath, size: u64, modified: Time) -> Self {
        Self::new(Kind::Partial, path, size, modified)
    }

    /// For a file that is written under its own name.
    pub fn own_name(path: &LocalPath, size: u64, modified: Time) -> Self {
        Self::new(Kind::OwnName, path, size, modified)
    }

    /// For a folder with `files` in it, and the lock file `token`. See [`KeptAlive`].
    pub fn folder(path: &LocalPath, token: &str) -> Self {
        let kind = Kind::Folder(token.to_owned());
        Self::new(kind, path, 0, Time::UNKNOWN)
    }

    fn new(kind: Kind, path: &LocalPath, size: u64, modified: Time) -> Self {
        let mut lines = LINES.lock();
        let Some(lines) = &mut *lines else {
            return Self(None);
        };
        let id = lines.next;
        lines.next += 1;
        let noted = Time::now();
        let left = Left {
            kind,
            size,
            modified,
            noted,
            path: path.clone(),
        };
        lines.add(id, line(id, Some(&left)));
        Self(Some((id, noted)))
    }

    /// The content is complete now, and this is what the file is like. For a file that takes long this also says that
    /// Bex was still at work on it, see [`verdict`].
    pub fn complete(&self, path: &LocalPath, size: u64, modified: Time) {
        if let (Some((id, noted)), Some(lines)) = (self.0, &mut *LINES.lock()) {
            let left = Left {
                kind: Kind::Partial,
                size,
                modified,
                noted, // the file was made then, and is known by it
                path: path.clone(),
            };
            lines.add(id, line(id, Some(&left)));
        }
    }

    /// Strikes it out unless the error leaves it open whether the file is still there: a server that is gone. Asking once
    /// more costs the next start nothing.
    pub fn end(self, e: &Error) {
        match e.kind() {
            ErrorKind::Offline | ErrorKind::Other => self.leave(),
            // Of its folder or its share, and not of the file.
            ErrorKind::NotFound if !is_gone(e) => self.leave(),
            _ => {}
        }
    }

    /// The file is still there and can't be reached. The next start tries again.
    pub fn leave(mut self) {
        self.0 = None;
    }
}

impl Drop for Note {
    fn drop(&mut self) {
        if let (Some((id, _)), Some(lines)) = (self.0, &mut *LINES.lock()) {
            lines.strike(id);
        }
    }
}

impl Lines {
    fn add(&mut self, id: u64, line: Vec<u8>) {
        self.write(&line);
        self.open.insert(id, line);
    }

    fn strike(&mut self, id: u64) {
        if self.open.remove(&id).is_some() {
            self.write(&line(id, None));
        }
    }

    /// A copy never fails because this does. Without the line, a file may stay behind.
    fn write(&mut self, line: &[u8]) {
        let written = self.try_write(line);
        if let Err(e) = written {
            log::debug!("the list of unfinished files: {e}");
        }
    }

    fn try_write(&mut self, line: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            fs::create_dir_all(&self.folder)?;
            let number = RandomState::new().build_hasher().finish();
            let path = self.folder.join(format!("{number:016x}{LIST}"));
            self.file = Some(alone(
                OpenOptions::new().write(true).create_new(true),
                &path,
            )?);
            self.length = 0;
        }
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        if self.length > LONG {
            // When Bex is ended in between, old lines follow, each with the one that strikes it out.
            let open: Vec<u8> = self.open.values().flatten().copied().collect();
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&open)?;
            file.set_len(open.len() as u64)?;
            self.length = open.len() as u64;
        }
        file.write_all(line)?;
        self.length += line.len() as u64;
        Ok(())
    }
}

/// `None` strikes it out. A sum in front of each line tells the whole ones from the torn.
fn line(id: u64, left: Option<&Left>) -> Vec<u8> {
    let mut body = Vec::new();
    match left {
        None => body.extend(format!("-\t{id}").bytes()),
        Some(left) => {
            let (kind, token) = match &left.kind {
                Kind::Partial => ("partial", ""),
                Kind::OwnName => ("own", ""),
                Kind::Folder(token) => ("folder", token.as_str()),
            };
            let (size, modified, noted) =
                (left.size, left.modified.filetime(), left.noted.filetime());
            body.extend(format!("+\t{id}\t{kind}\t{size}\t{modified}\t{noted}\t{token}\t").bytes());
            body.extend(left.path.as_bytes());
        }
    }
    let mut line = format!("{:016x}\t", sum(&body)).into_bytes();
    line.extend(body);
    line.push(b'\n');
    line
}

/// FNV-1a.
fn sum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// What is not struck out. Leaves out every line that is not exactly as it was written.
fn read(list: &[u8]) -> Vec<Left> {
    let mut open = HashMap::new();
    for line in list.split(|byte| *byte == b'\n') {
        let Some((id, left)) = read_line(line) else {
            continue;
        };
        match left {
            Some(left) => open.insert(id, left),
            None => open.remove(&id),
        };
    }
    open.into_values().collect()
}

fn read_line(line: &[u8]) -> Option<(u64, Option<Left>)> {
    fn number<T: FromStr>(field: Option<&[u8]>) -> Option<T> {
        std::str::from_utf8(field?).ok()?.parse().ok()
    }
    let (front, body) = (line.get(..16)?, line.get(17..)?);
    let front = std::str::from_utf8(front).ok()?;
    if line[16] != b'\t' || u64::from_str_radix(front, 16).ok()? != sum(body) {
        return None;
    }
    let mut fields = body.splitn(8, |byte| *byte == b'\t');
    let sign = fields.next()?;
    let id = number(fields.next())?;
    match sign {
        b"-" => return Some((id, None)),
        b"+" => {}
        _ => return None,
    }
    let kind = fields.next()?;
    let (size, modified, noted) = (
        number(fields.next())?,
        Time::from_filetime(number(fields.next())?),
        Time::from_filetime(number(fields.next())?),
    );
    let token = std::str::from_utf8(fields.next()?).ok()?;
    let kind = match kind {
        b"partial" => Kind::Partial,
        b"own" => Kind::OwnName,
        b"folder" if !token.is_empty() => Kind::Folder(token.to_owned()),
        _ => return None,
    };
    let path = LocalPath::from_wtf8(fields.next()?)?;
    Some((
        id,
        Some(Left {
            kind,
            size,
            modified,
            noted,
            path,
        }),
    ))
}

/// What there is at a path now.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Found {
    pub size: u64,
    pub created: Time,
    pub modified: Time,
    /// The last change of anything about it. Unlike the other two, no program sets it.
    pub changed: Time,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Delete,
    /// If there is nothing but zeros in it: Windows had made room for the content and not written it.
    DeleteZeros,
    Stay,
}

fn is_close(a: Time, b: Time) -> bool {
    a.is_known() && b.is_known() && a.since(b).max(b.since(a)) <= CLOSE
}

/// Whether the date is still the one that the disk gave the file when Bex made it, so that a complete copy would have
/// another one: Windows gives it the date of the original last.
///
/// That is clear when the two are far apart. When the original was saved right before, they are not, and then every doubt
/// counts, because the original may be gone: a copy keeps its date to the last digit only on a disk that has so many
/// digits, and it was saved before the copy was made.
fn has_own_date(left: &Left, found: &Found) -> bool {
    const MILLISECOND: i64 = 10_000;
    let (is, original) = (found.modified.filetime(), left.modified.filetime());
    // exFAT counts in hundredths of a second, FAT and some servers in one or two whole ones.
    let is_precise = is % (10 * MILLISECOND) != 0;
    !is_close(found.modified, left.modified)
        || is_precise
            && is.abs_diff(original) >= MILLISECOND as u64
            && is >= found.created.filetime()
}

/// Whether the file at the path that was written down is the one Bex left there. `last` is when that Bex wrote its last
/// line.
///
/// For both kinds it has to be made in the seconds after it was written down. A file that somebody saved under the name
/// later is another one, whatever its size.
///
/// Under its random name it also must not be changed in any way after the last sign of that Bex: written, renamed to
/// this name, or given a date. The disk or server keeps that time itself, so a program that saves a file with its old dates
/// is noticed too. Then an empty file goes, or one with exactly the size of what was copied, and either its date, or a
/// last write in the seconds in which it was made: Bex was ended before it got its date, or its content. So it is at
/// most a complete copy of a file that is still where it was, because a move deletes the original last.
///
/// Under its own name only a file without any content goes, and only if nothing about it was changed later. Bex makes
/// such a file only where there is none, so whoever wanted to have one of the same name there would have had to do it in
/// those same seconds, and leave it empty. A complete one stays: it is the copy that the person wanted. An empty file is
/// never that, because an empty original is not cleaned up after. One of the full size with only zeros in it can be, and
/// its date tells, see [`has_own_date`].
///
/// A server whose clock is wrong by more than these seconds keeps everything, and so does a disk that can't tell when a
/// file was changed (FAT) for the files under random names.
fn verdict(left: &Left, found: &Found, last: Time) -> Verdict {
    if !is_close(found.created, left.noted) {
        return Verdict::Stay;
    }
    let whole = found.size == left.size;
    match left.kind {
        Kind::Partial => {
            let dated = is_close(found.modified, left.modified);
            let untouched = found.changed.is_known()
                && last.is_known()
                && found.changed.since(last.max(left.noted)) <= CLOSE;
            if untouched
                && (whole || found.size == 0)
                && (dated || is_close(found.modified, found.created))
            {
                Verdict::Delete
            } else {
                Verdict::Stay
            }
        }
        Kind::OwnName if left.size > 0 && is_close(found.modified, left.noted) => {
            // Both by the clock of the disk or server. It doesn't have this one on FAT.
            let untouched =
                !found.changed.is_known() || found.changed.since(found.created) <= CLOSE;
            match found.size {
                0 if untouched => Verdict::Delete,
                1..=READ if whole && untouched && has_own_date(left, found) => Verdict::DeleteZeros,
                _ => Verdict::Stay,
            }
        }
        _ => Verdict::Stay,
    }
}

/// Whether Bex can have written this path down. Not a reason to delete anything: only a list that somebody else has
/// made has other ones.
fn is_likely(left: &Left) -> bool {
    let is_random = |name: &str| {
        name.strip_suffix(PARTIAL_SUFFIX)
            .and_then(|name| name.rsplit_once('.'))
            .is_some_and(|(_, signs)| {
                signs.len() == 8 && signs.bytes().all(|sign| sign.is_ascii_alphanumeric())
            })
    };
    let path = left.path.display();
    !path.split(['/', '\\']).any(|part| part == "..")
        && (left.kind != Kind::Partial
            || left
                .path
                .file_name()
                .is_some_and(|name| is_random(&name.display())))
}

/// Whether the error is about the whole share or drive. The next question would get the same answer, and with a password
/// that has changed each one may count as another failed sign-in.
fn is_of_the_root(e: &Error) -> bool {
    // No such drive, no such share.
    matches!(e.kind(), ErrorKind::Offline | ErrorKind::Auth) || matches!(e.code(), Some(15 | 67))
}

/// Deletes what an earlier Bex wrote down and left. Blocks, for long if a server doesn't answer: give it a thread that
/// nobody waits for.
pub fn tidy(folder: &Path) {
    let Ok(lists) = fs::read_dir(folder) else {
        return; // nothing was ever copied
    };
    // One question is enough to a server that doesn't answer or doesn't let us in.
    let mut gone: Vec<LocalPath> = Vec::new();
    for list in lists.flatten() {
        let path = list.path();
        if !list.file_name().to_string_lossy().ends_with(LIST) {
            continue;
        }
        // Fails if that Bex runs.
        let Ok(mut file) = alone(OpenOptions::new().read(true).write(true), &path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if let Err(e) = file.read_to_end(&mut bytes) {
            log::debug!("a list of unfinished files: {e}");
            continue;
        }
        let last = file.metadata().and_then(|list| list.modified());
        let last = last.map_or(Time::UNKNOWN, Time::from);
        let (mut deleted, mut stay) = (0, 0);
        for left in read(&bytes).into_iter().filter(is_likely) {
            let root = left.path.root();
            if gone.contains(&root) {
                stay += 1;
                continue;
            }
            let done = match &left.kind {
                Kind::Folder(token) => tidy_folder(&left.path, token, left.noted),
                _ => tidy_file(&left, last),
            };
            match done {
                Ok(true) => deleted += 1,
                Ok(false) => {} // it is not ours, or not any more
                Err(e) if is_gone(&e) => {}
                Err(e) => {
                    log::debug!("an unfinished file stays: {e}");
                    if is_of_the_root(&e) {
                        gone.push(root);
                    }
                    stay += 1;
                }
            }
        }
        if deleted > 0 {
            log::info!("deleted {deleted} unfinished items of a Bex that was ended");
        }
        let is_old = last.is_known() && Time::now().since(last) > GIVE_UP;
        drop(file);
        if (stay == 0 || is_old)
            && let Err(e) = fs::remove_file(&path)
        {
            log::debug!("a list of unfinished files stays: {e}");
        }
    }
}

/// Its folder is there and it isn't. When the folder can't be found either, a letter may belong to another server today.
pub fn is_gone(e: &Error) -> bool {
    e.kind() == ErrorKind::NotFound && e.code() == Some(2)
}

/// Whether the file was deleted.
fn tidy_file(left: &Left, last: Time) -> Result<bool> {
    let mut file = Held::open(&left.path)?;
    let delete = match verdict(left, &file.found()?, last) {
        Verdict::Delete => true,
        Verdict::DeleteZeros => file.has_only_zeros()?,
        Verdict::Stay => false,
    };
    if delete {
        file.delete(&left.path)?;
    }
    Ok(delete)
}

/// Deletes the folder of an extraction that was ended, if it has the lock file with the very name that was written down,
/// and nobody works in it.
///
/// It goes as a whole or it stays as a whole: when there is one file in it that Bex didn't leave there, somebody has found
/// the folder and uses it. Such a file was changed after Bex was last at work, or made before the extraction began and
/// moved here since, both by the clock of the disk or server it is on. What this can't tell from an unpacked file is a new
/// one that somebody else made in this hidden folder while Bex was at work in it, or copied there from another
/// drive. An extraction that ends in the normal way deletes that too.
///
/// A link is not ours either. Unpacking makes none, and nothing here follows one.
fn tidy_folder(outer: &LocalPath, token: &str, noted: Time) -> Result<bool> {
    let join = |folder: &LocalPath, name: &str| {
        folder
            .join(name)
            .ok_or_else(|| Error::from(ErrorKind::TooLong))
    };
    if !is_real_folder(outer)? {
        return Ok(false);
    }
    let mut is_empty = true;
    for child in fs::read_dir(outer.to_path_buf())? {
        let name = child?.file_name();
        if name != token && name != FILES {
            return Ok(false);
        }
        is_empty = false;
    }
    if is_empty {
        // Bex was ended before it made the lock file, or after it deleted it.
        let made = fs::symlink_metadata(outer.to_path_buf())?.created();
        let is_ours = is_close(made.map_or(Time::UNKNOWN, Time::from), noted);
        if is_ours {
            fs::remove_dir(outer.to_path_buf())?; // only if it is still empty
        }
        return Ok(is_ours);
    }
    let lock_path = join(outer, token)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .open(lock_path.to_path_buf())?;
    if lock.try_lock().is_err() {
        return Err(ErrorKind::InUse.into());
    }
    let about = lock.metadata()?;
    let last_beat = Time::from(about.modified()?);
    let began = about.created().map_or(Time::UNKNOWN, Time::from);
    let is_ours = |found: &Found| {
        found.changed.is_known()
            && found.changed.since(last_beat) <= AFTER_BEAT
            && began.is_known()
            && found.created >= began
    };
    let mut files = Vec::new();
    let mut folders = vec![join(outer, FILES)?];
    let mut next = 0;
    while next < folders.len() {
        let folder = folders[next].clone();
        next += 1;
        match is_real_folder(&folder) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(e) if is_gone(&e) && next == 1 => {
                folders.clear();
                break;
            }
            Err(e) => return Err(e),
        }
        for child in fs::read_dir(folder.to_path_buf())? {
            let child = child?;
            let path = folder
                .join(&bex_core::name::Name::from_os(&child.file_name()))
                .ok_or(ErrorKind::TooLong)?;
            let kind = child.file_type()?;
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            if kind.is_symlink() {
                return Ok(false);
            }
            match Held::open(&path)?.found() {
                Ok(found) if is_ours(&found) => {}
                Err(e) if e.kind() != ErrorKind::Unsupported => return Err(e),
                _ => return Ok(false),
            }
            files.push(path);
        }
    }
    for path in files {
        // Again, because the first look has let go of it.
        let file = Held::open(&path)?;
        if !is_ours(&file.found()?) {
            return Ok(false);
        }
        file.delete(&path)?;
    }
    // Only empty ones can be removed like this.
    for folder in folders.iter().rev() {
        fs::remove_dir(folder.to_path_buf())?;
    }
    fs::remove_file(lock_path.to_path_buf())?;
    drop(lock);
    fs::remove_dir(outer.to_path_buf())?;
    Ok(true)
}

/// The folder in the folder of an extraction where the files are.
pub const FILES: &str = "files";

/// Not a link to one.
fn is_real_folder(path: &LocalPath) -> Result<bool> {
    let about = fs::symlink_metadata(path.to_path_buf())?;
    #[cfg(windows)]
    let is_link = {
        use std::os::windows::fs::MetadataExt;
        about.file_attributes()
            & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0
            != 0
    };
    #[cfg(not(windows))]
    let is_link = about.is_symlink();
    Ok(about.is_dir() && !is_link)
}

/// Touches the lock file of a folder again and again, so that its date tells when somebody was last at work there.
pub struct KeptAlive {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl KeptAlive {
    /// `lock` is open for writing.
    pub fn new(lock: &File) -> Self {
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let thread = lock.try_clone().and_then(|mut lock| {
            std::thread::Builder::new()
                .name("bex-fileop-alive".into())
                .spawn(move || {
                    use std::sync::mpsc::RecvTimeoutError::Timeout;
                    while stopped.recv_timeout(BEAT) == Err(Timeout) {
                        if lock.write_all(b".").is_err() {
                            break; // what is written from now on will stay
                        }
                    }
                })
        });
        Self {
            stop: Some(stop),
            thread: thread.ok(),
        }
    }
}

impl Drop for KeptAlive {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A new file under a [`partial_name`](crate::partial_name) beside its future place, for whoever writes it in any order.
/// Hidden, and gone when this is dropped or the process ends.
pub struct HalfFile {
    file: Option<File>,
    path: LocalPath,
    /// It disappears when it is closed.
    doomed: bool,
    note: Option<Note>,
}

impl HalfFile {
    /// Makes it. Blocks.
    pub fn create(to: &LocalPath) -> Result<Self> {
        let path = partial_of(to)?;
        let note = Note::partial(&path, 0, Time::UNKNOWN);
        let (file, doomed) = sys::create_doomed(&path)?;
        Ok(Self {
            file: Some(file),
            path,
            doomed,
            note: Some(note),
        })
    }

    /// For writing. Close it before [`complete`](Self::complete).
    pub fn file(&self) -> Result<File> {
        let file = self.file.as_ref().ok_or(ErrorKind::NotFound)?;
        Ok(file.try_clone()?)
    }

    /// Where it is.
    pub fn path(&self) -> &LocalPath {
        &self.path
    }

    /// The content is complete. The file stays when it is closed, which happens here, so that it can be given its name.
    pub fn complete(&mut self) -> Result<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let about = file.metadata()?;
        if let Some(note) = &self.note {
            note.complete(&self.path, about.len(), Time::from(about.modified()?));
        }
        if self.doomed {
            sys::spare(&file)?;
            self.doomed = false;
        }
        Ok(())
    }

    /// It has its name now.
    pub fn placed(mut self) {
        self.doomed = true; // nothing to delete
    }
}

impl Drop for HalfFile {
    fn drop(&mut self) {
        self.file = None;
        if !self.doomed
            && let Err(e) = fs::remove_file(self.path.to_path_buf())
            && e.raw_os_error() != Some(2)
        {
            log::warn!("an unfinished file could not be deleted: {e}");
            if let Some(note) = self.note.take() {
                note.leave();
            }
        }
    }
}

/// Opens a list so that no other process can.
fn alone(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let file = options.open(path)?;
    #[cfg(not(windows))]
    file.try_lock()?;
    Ok(file)
}

use sys::Held;

#[cfg(windows)]
use crate::win::unfinished as sys;

/// For tests: what Windows does with one handle takes the path here.
#[cfg(not(windows))]
mod sys {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    pub struct Held(File);

    impl Held {
        pub fn open(path: &LocalPath) -> Result<Self> {
            let path = path.to_path_buf();
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(Error::unsupported());
            }
            Ok(Self(File::open(path)?))
        }

        pub fn found(&self) -> Result<Found> {
            let about = self.0.metadata()?;
            Ok(Found {
                size: about.len(),
                created: about.created().map_or(Time::UNKNOWN, Time::from),
                modified: Time::from(about.modified()?),
                changed: Time::from_unix(about.ctime(), about.ctime_nsec() as u32),
            })
        }

        pub fn has_only_zeros(&mut self) -> Result<bool> {
            has_only_zeros(&mut self.0)
        }

        pub fn delete(self, path: &LocalPath) -> Result<()> {
            Ok(fs::remove_file(path.to_path_buf())?)
        }
    }

    pub fn create_doomed(path: &LocalPath) -> Result<(File, bool)> {
        Ok((File::create_new(path.to_path_buf())?, false))
    }

    pub fn spare(_: &File) -> Result<()> {
        Ok(())
    }
}

/// Reads at most [`READ`] bytes.
pub(crate) fn has_only_zeros(file: &mut File) -> Result<bool> {
    let mut bytes = Vec::new();
    file.take(READ).read_to_end(&mut bytes)?;
    Ok(bytes.iter().all(|byte| *byte == 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list of a process is one for all tests.
    static ONE: Mutex<()> = Mutex::new(());

    struct Bench {
        temp: tempfile::TempDir,
        _one: parking_lot::MutexGuard<'static, ()>,
    }

    impl Bench {
        fn new() -> Self {
            let one = ONE.lock();
            let temp = tempfile::tempdir().unwrap();
            keep_in(temp.path().join("lists"));
            Self { temp, _one: one }
        }

        fn at(&self, name: &str) -> LocalPath {
            LocalPath::from_path(&self.temp.path().join(name)).unwrap()
        }

        fn file(&self, name: &str, content: &[u8], modified: Time) -> LocalPath {
            let path = self.at(name);
            fs::write(path.to_path_buf(), content).unwrap();
            if modified.is_known() {
                date(&path, Time::now(), modified);
            }
            path
        }

        /// Something that Bex wrote down that long ago.
        fn left(&self, path: &LocalPath, size: u64, ago: Duration) {
            Note::partial(path, size, *THEN).leave();
            self.noted(before(ago));
        }

        /// The last line is from that time.
        fn noted(&self, noted: Time) {
            let mut lines = LINES.lock();
            let lines = lines.as_mut().unwrap();
            let id = lines.next - 1;
            let mut left = read(&lines.open[&id]).remove(0);
            left.noted = noted;
            lines.add(id, line(id, Some(&left)));
        }

        /// The process has ended that long ago.
        fn ended(&self, ago: Duration) {
            self.end();
            for list in fs::read_dir(self.temp.path().join("lists")).unwrap() {
                let list = File::options().write(true).open(list.unwrap().path());
                let time = before(ago).to_system_time().unwrap();
                list.unwrap().set_modified(time).unwrap();
            }
        }

        /// The process ends, and another one starts.
        fn end(&self) {
            keep_in(self.temp.path().join("lists"));
        }

        fn tidy(&self) {
            tidy(&self.temp.path().join("lists"));
        }

        fn lists(&self) -> usize {
            fs::read_dir(self.temp.path().join("lists")).map_or(0, |all| all.count())
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            *LINES.lock() = None;
        }
    }

    /// Both at once: macOS moves the creation back when only the other date is set to before it.
    fn date(path: &LocalPath, created: Time, modified: Time) {
        #[cfg(target_os = "macos")]
        use std::os::darwin::fs::FileTimesExt;
        #[cfg(windows)]
        use std::os::windows::fs::FileTimesExt;
        let times = fs::FileTimes::new()
            .set_created(created.to_system_time().unwrap())
            .set_modified(modified.to_system_time().unwrap());
        let file = File::options().write(true).open(path.to_path_buf());
        file.unwrap().set_times(times).unwrap();
    }

    fn before(ago: Duration) -> Time {
        Time::from(std::time::SystemTime::now() - ago)
    }

    fn is_there(path: &LocalPath) -> bool {
        fs::symlink_metadata(path.to_path_buf()).is_ok()
    }

    static THEN: std::sync::LazyLock<Time> =
        std::sync::LazyLock::new(|| Time::from_filetime(133_000_000_000_000_000));

    #[test]
    fn what_was_left_goes_and_only_that() {
        let b = Bench::new();
        let saved = Time::from_filetime(Time::now().filetime() + 60 * 10_000_000);
        let whole = b.file("a.txt.00000001.bex-partial", b"whole", *THEN);
        let empty = b.file("b.txt.00000002.bex-partial", b"", Time::UNKNOWN);
        let zeros = b.file("c.txt.00000003.bex-partial", &[0; 9], Time::UNKNOWN);
        let done = b.file("d.txt.00000004.bex-partial", b"done", *THEN);
        // Never written down, whatever they are called.
        let own = b.file("e.txt.00000005.bex-partial", b"", Time::UNKNOWN);
        let changed = b.file("f.txt.00000006.bex-partial", b"HELLO", saved);
        let longer = b.file("g.txt.00000007.bex-partial", b"whole and more", *THEN);
        let half = b.file("h.txt.00000008.bex-partial", b"who", *THEN);
        for (path, size) in [(&whole, 5), (&empty, 7), (&zeros, 9)] {
            Note::partial(path, size, *THEN).leave();
        }
        for path in [&changed, &longer, &half] {
            Note::partial(path, 5, *THEN).leave();
        }
        drop(Note::partial(&done, 4, *THEN));
        // This process still runs, as far as anybody can tell.
        b.tidy();
        assert!(is_there(&whole) && is_there(&empty));
        b.end();
        b.tidy();
        for path in [&whole, &empty, &zeros] {
            assert!(!is_there(path), "{path}");
        }
        for path in [&done, &own, &changed, &longer, &half] {
            assert!(is_there(path), "{path}");
        }
        assert_eq!(b.lists(), 0);
    }

    /// Bex was ended, the person deleted what it left, and saved something of their own under the name.
    #[test]
    fn a_file_that_somebody_made_later_stays() {
        let b = Bench::new();
        let ago = Duration::from_secs(20);
        let same_size = b.file("a.txt.00000001.bex-partial", b"MINE!", Time::UNKNOWN);
        let empty = b.file("b.txt.00000002.bex-partial", b"", Time::UNKNOWN);
        let same_date = b.file("c.txt.00000003.bex-partial", b"MINE!", *THEN);
        for path in [&same_size, &empty, &same_date] {
            b.left(path, 5, ago);
        }
        b.end();
        b.tidy();
        for path in [&same_size, &empty, &same_date] {
            assert!(is_there(path), "{path}");
        }
        assert_eq!(b.lists(), 0);
    }

    /// Windows gives a new file the creation date of the one that had its name a moment ago, and some programs give a
    /// file its old date back after a change.
    #[test]
    fn a_file_that_was_changed_after_bex_ended_stays() {
        let ago = Duration::from_secs(20);
        for (ended, stays) in [(ago, true), (Duration::ZERO, false)] {
            let b = Bench::new();
            let path = b.file("a.txt.00000001.bex-partial", b"MINE!", Time::UNKNOWN);
            date(&path, before(ago), *THEN);
            b.left(&path, 5, ago);
            b.ended(ended);
            b.tidy();
            assert_eq!(is_there(&path), stays);
        }
    }

    #[test]
    fn completing_keeps_the_time_it_was_first_written_down() {
        let b = Bench::new();
        let path = b.at("a.txt.00000001.bex-partial");
        let note = Note::partial(&path, 0, Time::UNKNOWN);
        let first = note.0.unwrap().1;
        std::thread::sleep(Duration::from_millis(5));
        note.complete(&path, 7, *THEN);
        let lines = LINES.lock();
        let left = read(&lines.as_ref().unwrap().open[&note.0.unwrap().0]).remove(0);
        drop(lines);
        assert_eq!((left.size, left.noted), (7, first));
    }

    #[test]
    fn a_path_that_bex_does_not_write_down_is_left_alone() {
        let left = |kind, path: &str| Left {
            kind,
            size: 0,
            modified: *THEN,
            noted: *THEN,
            path: LocalPath::from_wtf8(path.as_bytes()).unwrap(),
        };
        let root = if cfg!(windows) { r"C:\a\" } else { "/a/" };
        let sep = if cfg!(windows) { r"\" } else { "/" };
        let at = |name: &str| format!("{root}{name}");
        assert!(is_likely(&left(
            Kind::Partial,
            &at("a..b.txt.k3x90a1b.bex-partial")
        )));
        assert!(is_likely(&left(Kind::OwnName, &at("a.txt"))));
        for name in ["a.txt", "a.bex-partial", "a.txt.k3x90a1.bex-partial"] {
            assert!(!is_likely(&left(Kind::Partial, &at(name))), "{name}");
        }
        // Not every way to make a path lets these in.
        let up = at(&format!("in{sep}..{sep}a.txt.k3x90a1b.bex-partial"));
        if let Some(path) = LocalPath::from_wtf8(up.as_bytes())
            && path.display().contains("..")
        {
            assert!(!is_likely(&left(Kind::Partial, &up)));
            assert!(!is_likely(&left(Kind::OwnName, &up)));
        }
    }

    #[test]
    fn only_what_is_about_the_share_spares_the_other_questions() {
        for code in [53, 64, 67, 15, 86, 1326, 1909] {
            assert!(is_of_the_root(&Error::from_windows(code)), "{code}");
        }
        for code in [2, 3, 5, 32] {
            assert!(!is_of_the_root(&Error::from_windows(code)), "{code}");
        }
    }

    #[test]
    fn a_folder_or_a_link_of_that_name_stays() {
        let b = Bench::new();
        let folder = b.at("a.00000001.bex-partial");
        fs::create_dir(folder.to_path_buf()).unwrap();
        Note::partial(&folder, 0, *THEN).leave();
        #[cfg(unix)]
        let (link, target) = {
            let target = b.file("real.txt", b"", Time::UNKNOWN);
            let link = b.at("b.00000002.bex-partial");
            std::os::unix::fs::symlink(target.to_path_buf(), link.to_path_buf()).unwrap();
            Note::partial(&link, 0, *THEN).leave();
            (link, target)
        };
        b.end();
        b.tidy();
        assert!(is_there(&folder));
        #[cfg(unix)]
        assert!(is_there(&link) && is_there(&target));
    }

    #[test]
    fn under_its_own_name_only_a_new_file_without_content_goes() {
        let now = Time::now();
        let left = |size| Left {
            kind: Kind::OwnName,
            size,
            modified: *THEN,
            noted: now,
            path: LocalPath::parse(r"C:\a.txt").unwrap_or_else(|| LocalPath::parse("/a").unwrap()),
        };
        let found = |size, created, modified| Found {
            size,
            created,
            modified,
            changed: modified,
        };
        let later = Time::from_filetime(now.filetime() + 60 * 10_000_000);
        assert_eq!(verdict(&left(9), &found(0, now, now), now), Verdict::Delete);
        assert_eq!(
            verdict(&left(9), &found(9, now, now), now),
            Verdict::DeleteZeros
        );
        for (size, there) in [
            (9, found(9, now, *THEN)),   // complete, with its date
            (0, found(0, now, now)),     // it has to be empty
            (9, found(4, now, now)),     // something else
            (9, found(0, later, later)), // made later by somebody
            (9, found(0, *THEN, *THEN)), // was there before
            (9, found(0, now, later)),   // emptied by somebody
            (9, found(0, Time::UNKNOWN, now)),
        ] {
            assert_eq!(
                verdict(&left(size), &there, now),
                Verdict::Stay,
                "{there:?}"
            );
        }
    }

    /// A document that was saved and copied at once: its date and the one of a leftover are seconds apart.
    #[test]
    fn a_leftover_of_a_file_that_was_just_saved_goes_too() {
        let noted = Time::from_filetime(THEN.filetime() + 1_234_567);
        let after = |ms: i64| Time::from_filetime(noted.filetime() + ms * 10_000);
        let left = |modified| Left {
            kind: Kind::OwnName,
            size: 9,
            modified,
            noted,
            path: LocalPath::parse(r"C:\a.txt").unwrap_or_else(|| LocalPath::parse("/a").unwrap()),
        };
        let found = |size, created, modified| Found {
            size,
            created,
            modified,
            changed: modified,
        };
        // An empty file is never the copy of one with content, whatever its date.
        for saved in [noted, after(3), after(-300), after(-4000), after(2000)] {
            let there = found(0, after(3), after(3));
            assert_eq!(verdict(&left(saved), &there, noted), Verdict::Delete);
        }
        // Room was made for the content, and the date is still that of the making.
        for saved in [after(-300), after(-4000), after(2000)] {
            let there = found(9, after(3), after(3));
            assert_eq!(verdict(&left(saved), &there, noted), Verdict::DeleteZeros);
        }
        // Complete, and really full of zeros. The original may be gone since.
        let saved = after(-300);
        let whole = Time::from_filetime(THEN.filetime()); // to the second, as some disks keep it
        for (saved, there) in [
            (saved, found(9, after(3), saved)),
            (after(2000), found(9, after(3), after(2000))), // from a server that is ahead
            (saved, found(9, after(3), whole)),
            (
                after(2000),
                found(
                    9,
                    after(3),
                    Time::from_filetime(whole.filetime() + 20_000_000),
                ),
            ),
            // Saved once more after Bex had listed it.
            (after(-3000), found(9, after(3), saved)),
            // Too close to tell.
            (noted, found(9, noted, noted)),
        ] {
            let verdict = verdict(&left(saved), &there, noted);
            assert_eq!(verdict, Verdict::Stay, "{there:?}");
        }
    }

    #[test]
    fn an_empty_file_that_somebody_touched_stays() {
        let now = Time::now();
        let after = |s: i64| Time::from_filetime(now.filetime() + s * 10_000_000);
        let left = Left {
            kind: Kind::OwnName,
            size: 9,
            modified: now,
            noted: now,
            path: LocalPath::parse(r"C:\a.txt").unwrap_or_else(|| LocalPath::parse("/a").unwrap()),
        };
        let found = |created, modified, changed| Found {
            size: 0,
            created,
            modified,
            changed,
        };
        // FAT has no date of the last change.
        for changed in [now, Time::UNKNOWN] {
            let there = found(now, now, changed);
            assert_eq!(verdict(&left, &there, now), Verdict::Delete);
        }
        for there in [
            found(now, now, after(60)), // hidden, renamed, or its dates set back
            found(now, after(60), after(60)),
            found(after(60), after(60), after(60)),
            found(after(-60), after(-60), after(-60)),
            found(after(-60), now, now),
        ] {
            // Also if Bex was at work long after.
            for last in [now, after(60)] {
                assert_eq!(verdict(&left, &there, last), Verdict::Stay, "{there:?}");
            }
        }
    }

    /// The same with files, from the note to the next start.
    #[test]
    fn a_file_that_was_just_saved_leaves_no_empty_copy() {
        let b = Bench::new();
        let saved = Time::now();
        let empty = b.file("a.txt", b"", Time::UNKNOWN);
        let complete = b.file("b.txt", b"hello", saved);
        let zeros = b.file("c.txt", &[0; 5], saved);
        let nothing = b.file("d.txt", b"", saved); // the copy of an empty file
        for (path, size) in [(&empty, 5), (&complete, 5), (&zeros, 5), (&nothing, 0)] {
            Note::own_name(path, size, saved).leave();
        }
        b.end();
        b.tidy();
        assert!(!is_there(&empty));
        for path in [&complete, &zeros, &nothing] {
            assert!(is_there(path), "{path}");
        }
        assert_eq!(b.lists(), 0);
    }

    #[test]
    fn a_large_file_without_content_goes_if_nobody_touched_it() {
        let now = Time::now();
        let later = Time::from_filetime(now.filetime() + 60 * 10_000_000);
        let left = Left {
            kind: Kind::Partial,
            size: 1 << 30,
            modified: *THEN,
            noted: now,
            path: LocalPath::parse(r"C:\a.txt").unwrap_or_else(|| LocalPath::parse("/a").unwrap()),
        };
        let found = |size, created, modified, changed| Found {
            size,
            created,
            modified,
            changed,
        };
        let (large, half) = (1 << 30, 1 << 29);
        // `last` is later than the file for one that took long.
        for (last, there) in [
            (now, found(large, now, now, now)),
            (now, found(large, now, *THEN, now)),
            (now, found(0, now, now, now)),
            (later, found(large, now, *THEN, later)),
        ] {
            assert_eq!(verdict(&left, &there, last), Verdict::Delete, "{there:?}");
        }
        let never = Time::UNKNOWN;
        for (last, there) in [
            (now, found(large, now, later, later)),
            (now, found(half, now, now, now)),
            (now, found(half, now, *THEN, now)),
            (now, found(large, later, later, later)), // another file
            (later, found(large, later, later, later)), // also if Bex was at work long after
            (later, found(0, later, later, later)),
            (later, found(large, later, *THEN, later)),
            (later, found(0, now, later, later)),   // emptied
            (now, found(large, now, *THEN, later)), // changed, and its date given back
            (now, found(large, *THEN, *THEN, now)),
            (now, found(large, never, now, now)),
            (now, found(large, now, now, never)),
        ] {
            assert_eq!(verdict(&left, &there, last), Verdict::Stay, "{there:?}");
        }
    }

    #[test]
    fn a_damaged_list_deletes_nothing_it_does_not_name() {
        let path =
            LocalPath::parse(r"C:\a\b.txt").unwrap_or_else(|| LocalPath::parse("/b").unwrap());
        let left = Left {
            kind: Kind::Folder("in use 1-2-3".into()),
            size: 7,
            modified: *THEN,
            noted: *THEN,
            path,
        };
        let whole = line(3, Some(&left));
        assert_eq!(read(&whole), std::slice::from_ref(&left));
        let both = [&whole[..], &line(3, None)].concat();
        assert!(read(&both).is_empty());
        for end in 0..whole.len() - 1 {
            assert!(read(&whole[..end]).is_empty(), "{end}");
            // What comes after a torn line still counts.
            let torn = [&whole[..end], b"\n", &whole].concat();
            assert_eq!(read(&torn).len(), 1);
        }
        for at in 0..whole.len() - 1 {
            let mut bad = whole.clone();
            bad[at] ^= 1;
            // Letters of the sum may change their case and stay the same number.
            assert!(read(&bad).iter().all(|found| *found == left), "{at}");
        }
        assert!(read(&[0xff; 300]).is_empty());
    }

    #[test]
    fn what_a_lost_server_may_still_have_stays_on_the_list() {
        let b = Bench::new();
        let paths = ["1", "2", "3", "4"]
            .map(|sign| b.file(&format!("a.0000000{sign}.bex-partial"), b"", Time::UNKNOWN));
        let errors = [
            ErrorKind::Offline.into(),
            ErrorKind::NotFound.into(), // without the code that says that it is the file
            Error::from(io::Error::from_raw_os_error(2)),
            Error::cancelled(),
        ];
        for (path, e) in paths.iter().zip(&errors) {
            Note::partial(path, 1, *THEN).end(e);
        }
        b.end();
        b.tidy();
        assert_eq!(
            paths.map(|path| is_there(&path)),
            [false, false, true, true]
        );
    }

    #[test]
    fn a_long_list_is_written_anew() {
        let b = Bench::new();
        let first = b.file("x.00000001.bex-partial", b"", Time::UNKNOWN);
        let note = Note::partial(&first, 1, *THEN);
        let other = b.at("y.00000002.bex-partial");
        for _ in 0..8000 {
            drop(Note::partial(&other, 1, *THEN));
        }
        let length = |b: &Bench| {
            let mut lists = fs::read_dir(b.temp.path().join("lists")).unwrap();
            lists.next().unwrap().unwrap().metadata().unwrap().len()
        };
        assert!(length(&b) < LONG + 4096);
        note.leave();
        b.end();
        b.tidy();
        assert!(!is_there(&first));
    }

    #[test]
    fn a_place_that_is_not_there_is_asked_again() {
        let b = Bench::new();
        let far = b.at("gone").join("a.00000001.bex-partial").unwrap();
        Note::partial(&far, 1, *THEN).leave();
        // Mapped to nothing today.
        #[cfg(windows)]
        {
            b.end();
            b.tidy();
            assert_eq!(b.lists(), 1);
        }
    }

    /// Through the administrative share of its disk. `None` where that can't be reached, and the test says so.
    #[cfg(windows)]
    fn on_share(path: &LocalPath) -> Option<LocalPath> {
        let text = path.display().into_owned();
        let there = format!(r"\\localhost\{}${}", &text[..1], &text[2..]);
        let there = LocalPath::parse(&there).unwrap();
        fs::metadata(there.parent().unwrap().to_path_buf())
            .inspect_err(|e| eprintln!("skipped, there is no way to {there}: {e}"))
            .ok()
            .map(|_| there)
    }

    /// A mark on a server can't be taken back: the file would go when the other program closes it, whoever that is.
    #[cfg(windows)]
    #[test]
    fn what_somebody_has_open_stays_until_the_start_after() {
        let b = Bench::new();
        let here = b.file("a.txt.00000001.bex-partial", b"whole", *THEN);
        let paths = std::iter::once(here.clone()).chain(on_share(&here));
        for path in paths {
            for holder in [&here, &path] {
                b.file("a.txt.00000001.bex-partial", b"whole", *THEN);
                Note::partial(&path, 5, *THEN).leave();
                b.end();
                let mut theirs = File::open(holder.to_path_buf()).unwrap();
                b.tidy();
                // Neither gone nor marked: it opens, and there is as much in it as before.
                assert_eq!(fs::read(path.to_path_buf()).unwrap(), b"whole", "{path}");
                let mut read = Vec::new();
                theirs.read_to_end(&mut read).unwrap();
                drop(theirs);
                assert_eq!(fs::read(path.to_path_buf()).unwrap(), b"whole", "{path}");
                b.tidy();
                assert!(!is_there(&here), "{path}, held by {holder}");
            }
        }
    }

    /// There a copy gets its name before it is closed.
    #[cfg(windows)]
    #[test]
    fn a_copy_that_arrived_on_a_server_is_not_on_the_list() {
        use crate::{FastOps, win::file_ops::WindowsFileOps};
        let b = Bench::new();
        let content = vec![7; 3 << 20];
        let from = b.file("from.bin", &content, *THEN);
        let here = b.at("arrived.bin");
        for to in std::iter::once(here.clone()).chain(on_share(&here)) {
            for replace in [false, true] {
                let job = bex_core::job::JobCtl::default();
                let go_on = &mut |_| std::ops::ControlFlow::Continue(());
                WindowsFileOps
                    .copy(&from, &to, replace, &job, go_on)
                    .unwrap();
                let lines = LINES.lock();
                let open = lines.as_ref().unwrap().open.values();
                let ours = |left: &Left| left.path.display().contains("arrived.bin");
                assert!(!open.flat_map(|line| read(line)).any(|left| ours(&left)));
                drop(lines);
                // Bex was ended after the name and before it was struck out.
                let partial = partial_of(&to).unwrap();
                Note::partial(&partial, content.len() as u64, *THEN).leave();
                b.end();
                b.tidy();
                assert_eq!(fs::read(here.to_path_buf()).unwrap(), content);
            }
            fs::remove_file(here.to_path_buf()).unwrap();
        }
    }

    fn extraction(b: &Bench) -> (LocalPath, LocalPath, LocalPath) {
        let outer = b.at(".a.bex-partial");
        let files = outer.join(FILES).unwrap();
        fs::create_dir_all(files.join("sub").unwrap().to_path_buf()).unwrap();
        let token = outer.join("in use 7").unwrap();
        fs::write(token.to_path_buf(), "").unwrap();
        for name in ["a", "sub/x", "z"] {
            fs::write(files.to_path_buf().join(name), "x").unwrap();
        }
        Note::folder(&outer, "in use 7").leave();
        (outer, files, token)
    }

    #[test]
    fn half_an_extraction_goes_when_nobody_works_there() {
        let b = Bench::new();
        let (outer, _, token) = extraction(&b);
        b.end();
        let theirs = File::open(token.to_path_buf()).unwrap();
        theirs.try_lock().unwrap();
        b.tidy();
        assert!(is_there(&outer), "somebody has taken it over");
        drop(theirs);
        b.tidy();
        assert!(!is_there(&outer));
        assert_eq!(b.lists(), 0);
    }

    #[test]
    fn an_extraction_that_somebody_else_touched_stays() {
        for change in 0..5 {
            let b = Bench::new();
            let (outer, files, token) = extraction(&b);
            b.end();
            match change {
                // Something beside it.
                0 => fs::write(outer.join("mine").unwrap().to_path_buf(), "").unwrap(),
                // Another lock file: another extraction.
                1 => {
                    let other = outer.join("in use 8").unwrap();
                    fs::rename(token.to_path_buf(), other.to_path_buf()).unwrap();
                }
                // A file from before, moved here while Bex was at work.
                2 => date(&files.join("z").unwrap(), *THEN, *THEN),
                // One that can't be looked at.
                #[cfg(unix)]
                3 => {
                    let link = files.join("sub").unwrap().join("link").unwrap();
                    std::os::unix::fs::symlink("/", link.to_path_buf()).unwrap();
                }
                // Files that are newer than the last sign of life.
                _ => {
                    let file = File::options().write(true).open(token.to_path_buf());
                    let old = std::time::SystemTime::now() - Duration::from_secs(60);
                    file.unwrap().set_modified(old).unwrap();
                }
            }
            b.tidy();
            // Not only the file that was touched, but all of them.
            for name in ["a", "sub/x", "z"] {
                assert!(files.to_path_buf().join(name).exists(), "{change} {name}");
            }
        }
    }

    /// Bex was ended right after it made the folder.
    #[test]
    fn an_empty_folder_goes_if_bex_made_it() {
        for (is_ours, files) in [(true, 0), (false, 0), (true, 1)] {
            let b = Bench::new();
            let outer = b.at(".a.bex-partial");
            fs::create_dir(outer.to_path_buf()).unwrap();
            for file in 0..files {
                fs::write(outer.join(&*file.to_string()).unwrap().to_path_buf(), "").unwrap();
            }
            Note::folder(&outer, "in use 7").leave();
            if !is_ours {
                b.noted(before(Duration::from_secs(60)));
            }
            b.end();
            b.tidy();
            assert_eq!(is_there(&outer), !is_ours || files > 0, "{is_ours} {files}");
            assert_eq!(b.lists(), 0);
        }
    }

    /// Whoever put it there uses the folder. It is not looked at again at every start.
    #[test]
    fn a_link_in_an_extraction_ends_the_matter() {
        let b = Bench::new();
        let (_, files, _) = extraction(&b);
        let theirs = b.at("theirs");
        fs::create_dir(theirs.to_path_buf()).unwrap();
        fs::write(theirs.to_path_buf().join("own.txt"), "mine").unwrap();
        let link = files.join("sub").unwrap().join("link").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(theirs.to_path_buf(), link.to_path_buf()).unwrap();
        // A junction, which needs no administrator.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([link.to_path_buf(), theirs.to_path_buf()])
                .status()
                .unwrap()
                .success()
        );
        b.end();
        b.tidy();
        assert_eq!(b.lists(), 0);
        assert!(fs::symlink_metadata(link.to_path_buf()).is_ok());
        let own = fs::read_to_string(theirs.to_path_buf().join("own.txt"));
        assert_eq!(own.unwrap(), "mine");
        for name in ["a", "sub/x", "z"] {
            assert!(files.to_path_buf().join(name).exists(), "{name}");
        }
    }

    #[test]
    fn a_half_file_goes_unless_it_is_placed() {
        let b = Bench::new();
        let to = b.at("all.zip");
        let half = HalfFile::create(&to).unwrap();
        half.file().unwrap().write_all(b"PK").unwrap();
        let path = half.path().clone();
        assert!(is_there(&path));
        drop(half);
        assert!(!is_there(&path));
        let mut half = HalfFile::create(&to).unwrap();
        half.file().unwrap().write_all(b"PK").unwrap();
        half.complete().unwrap();
        fs::rename(half.path().to_path_buf(), to.to_path_buf()).unwrap();
        half.placed();
        assert_eq!(fs::read(to.to_path_buf()).unwrap(), b"PK");
        // Ended between the last byte and the name.
        let mut half = HalfFile::create(&to).unwrap();
        half.file().unwrap().write_all(b"PK").unwrap();
        half.complete().unwrap();
        let path = half.path().clone();
        std::mem::forget(half);
        b.end();
        b.tidy();
        assert!(!is_there(&path) && is_there(&to));
    }
}
