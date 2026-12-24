//! What was done, so that it can be undone.
//!
//! One file of JSON lines per job, appended to while the job runs. It is on disk because a copy of a million files into
//! a folder that exists is a million lines, and nobody needs them in memory.
//!
//! A folder that a job made is one line, whatever is in it: how many items, and a hash over their names, sizes and
//! dates. That is enough to notice a change, and it keeps the journal small.
//!
//! A job that did something but can't be undone has a record as well, and takes its place among the others. Otherwise the
//! next Ctrl+Z would reach past it, to something older in a folder that nobody is looking at.

use std::{
    collections::{HashSet, VecDeque, hash_map::DefaultHasher},
    fs::{self, File},
    hash::{Hash, Hasher},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bex_core::{
    entry::{Attrs, Entry, Kind, Time},
    location::Location,
};
use parking_lot::Mutex;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{
    job::JobId,
    request::{Direction, JobKind, NoUndo, Undoable, same_date},
};

/// How many jobs can be undone (ux-spec.md, section 13).
const STEPS_BACK: usize = 50;

/// A [`Location`] as text that brings back exactly the same one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Key(pub Location);

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.0.to_key())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Location::from_key(&text)
            .map(Key)
            .ok_or_else(|| de::Error::custom("not a location"))
    }
}

/// How to recognize an item later.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Facts {
    #[serde(rename = "d")]
    Folder,
    #[serde(rename = "l")]
    Link,
    #[serde(rename = "f")]
    File(u64, i64),
}

impl Facts {
    pub fn of(entry: &Entry) -> Self {
        if entry.attrs.is_link() {
            Self::Link
        } else if entry.kind.is_container() {
            Self::Folder
        } else {
            Self::File(entry.size, entry.modified.filetime())
        }
    }

    pub fn fit(self, entry: &Entry) -> bool {
        match (self, Self::of(entry)) {
            (Self::File(size, then), Self::File(now_size, now)) => {
                size == now_size && same_date(Time::from_filetime(then), Time::from_filetime(now))
            }
            (before, now) => before == now,
        }
    }
}

/// The content of a folder in one number. The order of the items doesn't matter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Content {
    #[serde(rename = "n")]
    count: u64,
    #[serde(rename = "h")]
    hash: u64,
}

impl Content {
    pub fn add(&mut self, name: &[u8], facts: Facts) {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        match facts {
            Facts::Folder => 0u8.hash(&mut hasher),
            Facts::Link => 1u8.hash(&mut hasher),
            Facts::File(size, modified) => {
                // FAT rounds up to two seconds. Rounding here as well makes both the same.
                (
                    2u8,
                    size,
                    modified.max(0).cast_unsigned().div_ceil(20_000_000),
                )
                    .hash(&mut hasher)
            }
        }
        self.count = self.count.wrapping_add(1);
        self.hash = self.hash.wrapping_add(hasher.finish());
    }

    /// Takes back an [`add`](Self::add) with the same facts.
    pub fn remove(&mut self, name: &[u8], facts: Facts) {
        let mut one = Self::default();
        one.add(name, facts);
        self.count = self.count.wrapping_sub(one.count);
        self.hash = self.hash.wrapping_sub(one.hash);
    }

    /// Both together.
    pub fn plus(self, other: Self) -> Self {
        Self {
            count: self.count.wrapping_add(other.count),
            hash: self.hash.wrapping_add(other.hash),
        }
    }
}

/// Something that was done and can be taken back, or not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Step {
    /// A file or a link that wasn't there before.
    #[serde(rename = "made")]
    Made { at: Key, is: Facts },
    /// A folder that wasn't there before, with what the job put in it.
    #[serde(rename = "tree")]
    Tree {
        at: Key,
        /// Where it came from, if it was moved.
        from: Option<Key>,
        /// Not inside another folder of the same job.
        top: bool,
        /// Moved with everything in it, so that nothing is left at `from`.
        whole: bool,
        has: Content,
    },
    /// Renamed, or moved one by one.
    #[serde(rename = "moved")]
    Moved { from: Key, to: Key, is: Facts },
    /// A folder that was empty after its content had moved into one that was there already.
    #[serde(rename = "emptied")]
    Emptied {
        at: Key,
        modified: i64,
        /// Unknown in journals from before it was written down.
        #[serde(default)]
        created: i64,
        attrs: u32,
    },
    /// The opposite, by an undo: made again, so that things could move back into it.
    #[serde(rename = "refilled")]
    Refilled { at: Key },
    /// Is in the Recycle Bin.
    #[serde(rename = "recycled")]
    Recycled { from: Key, bin: Key },
    /// Came back from the Recycle Bin.
    #[serde(rename = "restored")]
    Restored { at: Key, is: Facts },
    /// What was in a folder when an undo recycled it. A redo brings it back like that, and whoever undoes the redo
    /// has to know whether it still is.
    #[serde(rename = "had")]
    Had { at: Key, has: Content },
    /// Replaced or deleted for good. If the same job had put something there before, that is gone as well.
    #[serde(rename = "lost")]
    Lost { at: Key },
    /// Something was done in S3 or taken out of it, and nothing there can be undone. One of these says it for all.
    #[serde(rename = "s3")]
    InS3,
}

#[derive(Serialize, Deserialize)]
struct Header {
    kind: JobKind,
}

/// The journal of a running job.
pub(crate) struct Journal(Mutex<Open>);

struct Open {
    kind: JobKind,
    store: Store,
    steps: usize,
    lost: usize,
    in_s3: bool,
    broken: bool,
}

enum Store {
    Memory(Vec<Step>),
    File(PathBuf, BufWriter<File>),
}

impl Journal {
    pub fn new(folder: Option<&Path>, kind: JobKind) -> Self {
        let file = folder.and_then(|folder| {
            let created = fs::create_dir_all(folder).and_then(|()| create(folder, kind));
            created
                .inspect_err(|e| log::warn!("no journal in {}: {e}", folder.display()))
                .ok()
        });
        Self(Mutex::new(Open {
            kind,
            store: file.map_or(Store::Memory(Vec::new()), |(path, file)| {
                Store::File(path, file)
            }),
            steps: 0,
            lost: 0,
            in_s3: false,
            broken: false,
        }))
    }

    /// Adds what was just done.
    pub fn add(&self, step: Step) {
        let mut open = self.0.lock();
        match step {
            Step::Lost { .. } => open.lost += 1,
            Step::InS3 if open.in_s3 => return,
            Step::InS3 => open.in_s3 = true,
            Step::Had { .. } => {} // nothing was done
            _ => open.steps += 1,
        }
        let written = match &mut open.store {
            Store::Memory(steps) => {
                steps.push(step);
                Ok(())
            }
            Store::File(_, file) => write_line(file, &step),
        };
        if let Err(e) = written
            && !open.broken
        {
            log::warn!("can't write the journal, so this can't be undone: {e}");
            open.broken = true;
        }
    }

    /// How many things were replaced or deleted for good so far.
    pub fn lost(&self) -> u64 {
        self.0.lock().lost as u64
    }

    /// Ends the journal. `None` if nothing was done. With [`Undoable::No`] and a record, something was, and the record
    /// only holds its place among the others.
    pub fn finish(self, job: JobId) -> (Undoable, Option<Record>) {
        let open = self.0.into_inner();
        let (kind, final_ones) = (open.kind, open.lost > 0 || open.in_s3);
        let nothing_done = open.steps == 0 && !final_ones;
        let steps = match open.store {
            Store::Memory(steps) => Steps::Memory(steps.into()),
            Store::File(path, mut file) => {
                let good = file.flush().is_ok() && !open.broken;
                drop(file);
                if good && !nothing_done {
                    Steps::File(path)
                } else {
                    let _ = fs::remove_file(path);
                    Steps::Unwritten
                }
            }
        };
        if nothing_done {
            return (Undoable::No, None);
        }
        let undoable = match steps {
            Steps::Unwritten => Undoable::No,
            _ if open.steps == 0 => Undoable::No,
            _ if final_ones => Undoable::Partly,
            _ => Undoable::Yes,
        };
        (undoable, Some(Record { job, kind, steps }))
    }
}

fn create(folder: &Path, kind: JobKind) -> std::io::Result<(PathBuf, BufWriter<File>)> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // Two jobs in the same instant, or two programs, find another number.
    for number in now.. {
        let path = folder.join(format!("{number:030}.{UNDO}"));
        match File::create_new(&path) {
            Ok(file) => {
                let mut file = BufWriter::new(file);
                write_line(&mut file, &Header { kind })?;
                return Ok((path, file));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the range of u128 has an end, but not today")
}

fn write_line(file: &mut BufWriter<File>, line: &impl Serialize) -> std::io::Result<()> {
    serde_json::to_writer(&mut *file, line)?;
    file.write_all(b"\n")
}

const UNDO: &str = "undo.jsonl";
const REDO: &str = "redo.jsonl";

/// The finished journal of a job.
#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub job: JobId,
    pub kind: JobKind,
    steps: Steps,
}

#[derive(Clone, Debug)]
enum Steps {
    Memory(Arc<[Step]>),
    File(PathBuf),
    /// They could not be written down, for example because the disk is full.
    Unwritten,
    /// The job still runs.
    Unfinished,
}

impl Record {
    /// Stands for a job that still runs. Taking it back only says so.
    pub fn unfinished(job: JobId, kind: JobKind) -> Self {
        Self {
            job,
            kind,
            steps: Steps::Unfinished,
        }
    }

    /// Why there is nothing to read.
    pub fn has_no_steps(&self) -> Option<NoUndo> {
        match self.steps {
            Steps::Unwritten => Some(NoUndo::NotWrittenDown),
            Steps::Unfinished => Some(NoUndo::NotFinished),
            Steps::Memory(_) | Steps::File(_) => None,
        }
    }

    /// Reads all steps, in the order in which they happened.
    pub fn read(&self) -> std::io::Result<Vec<Step>> {
        let path = match &self.steps {
            Steps::Memory(steps) => return Ok(steps.to_vec()),
            Steps::File(path) => path,
            Steps::Unwritten | Steps::Unfinished => {
                return Err(std::io::ErrorKind::NotFound.into());
            }
        };
        BufReader::new(File::open(path)?)
            .lines()
            .skip(1)
            .map(|line| Ok(serde_json::from_str(&line?)?))
            .collect()
    }

    fn load(path: PathBuf) -> Option<Self> {
        let mut first = String::new();
        BufReader::new(File::open(&path).ok()?)
            .read_line(&mut first)
            .ok()?;
        let header: Header = serde_json::from_str(&first).ok()?;
        Some(Self {
            job: JobId(0),
            kind: header.kind,
            steps: Steps::File(path),
        })
    }

    /// Forgets it. Removes a file, so not for the UI thread.
    pub fn remove(self) {
        if let Steps::File(path) = self.steps {
            let _ = fs::remove_file(path);
        }
    }

    /// Marks the file, for a program that comes later, as one to undo or to redo.
    pub fn mark(&mut self, can_be_undone: bool) {
        let suffix = if can_be_undone { UNDO } else { REDO };
        let Steps::File(path) = &mut self.steps else {
            return;
        };
        let stem = path.file_name().and_then(|n| n.to_str()?.split('.').next());
        let Some(new) = stem.map(|stem| path.with_file_name(format!("{stem}.{suffix}"))) else {
            return;
        };
        if new != *path && fs::rename(&*path, &new).is_ok() {
            *path = new;
        }
    }
}

/// What somebody wants to undo or redo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Take {
    /// The latest job.
    Undo,
    /// The one that was undone last.
    Redo,
    /// Undo this one.
    Job(JobId),
}

/// The jobs that can be undone and redone, the latest at the end.
#[derive(Default)]
pub(crate) struct History {
    pub undo: Vec<Record>,
    pub redo: Vec<Record>,
    /// Something is being undone or redone. The next one needs the files where this one puts them, and only when it is
    /// over is it known what can be undone or redone next.
    pub busy: bool,
    /// What was asked for since.
    pub next: VecDeque<Take>,
    /// When the person was last told that a step can't be taken back, and won't be tried again.
    told: Option<Instant>,
    /// The latest job of which they were told that it isn't finished. That is said once.
    told_unfinished: Option<JobId>,
}

impl History {
    /// The job that Ctrl+Z is about although it still runs, because it is the last thing the person did. Not when they
    /// were told so already: then they mean what was before.
    pub fn not_finished(&self, running: Option<(JobId, JobKind)>) -> Option<(JobId, JobKind)> {
        running.filter(|(job, _)| {
            self.undo.last().is_none_or(|last| last.job < *job)
                && self.told_unfinished.is_none_or(|told| told < *job)
        })
    }

    /// Whether the person can't have read yet that a step can't be taken back. Then another Ctrl+Z, or a key that is
    /// held down, isn't about the step before that one. Each of them starts the time again.
    pub fn is_being_told(&mut self, takes: Duration) -> bool {
        let early = self.told.is_some_and(|told| told.elapsed() < takes);
        self.told = early.then(Instant::now);
        early
    }

    /// Takes out what was asked for. `running` is the latest job that isn't over.
    pub fn take(
        &mut self,
        what: Take,
        running: Option<(JobId, JobKind)>,
    ) -> Option<(Record, Direction)> {
        match what {
            Take::Undo if let Some((job, kind)) = self.not_finished(running) => {
                self.told_unfinished = Some(job);
                Some((Record::unfinished(job, kind), Direction::Undo))
            }
            Take::Undo => Some((self.undo.pop()?, Direction::Undo)),
            Take::Redo => Some((self.redo.pop()?, Direction::Redo)),
            Take::Job(id) => {
                let at = self.undo.iter().position(|record| record.job == id)?;
                Some((self.undo.remove(at), Direction::Undo))
            }
        }
    }

    /// An undo or a redo has ended. If it didn't work, what was to follow would work on the wrong files. `gave_up`: it
    /// never will work, and what comes next is another step.
    pub fn is_over(&mut self, it_worked: bool, gave_up: bool) {
        self.busy = false;
        if gave_up {
            self.told = Some(Instant::now());
        }
        if !it_worked {
            self.next.clear();
        }
    }

    /// Reads what an earlier run left in a folder.
    pub fn load(folder: &Path) -> Self {
        let mut files: Vec<_> = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .filter_map(|file| Some(file.ok()?.path()))
            .collect();
        files.sort();
        let mut history = Self::default();
        for path in files {
            let name = path.to_string_lossy().into_owned();
            if name.ends_with(UNDO) {
                history.undo.extend(Record::load(path));
            } else if name.ends_with(REDO) {
                history.redo.extend(Record::load(path));
            }
        }
        history
    }

    /// Removes what an earlier run left. Undo ends when Bex closes (ux-spec.md, section 13).
    pub fn forget(folder: &Path) {
        let history = Self::load(folder);
        let all = history.undo.into_iter().chain(history.redo);
        all.for_each(Record::remove);
    }

    /// Takes in a job the person asked for. What was undone before it can't be redone any more.
    ///
    /// Returns the records that are not needed any longer, because removing them is I/O and this is under a lock.
    #[must_use]
    pub fn did(&mut self, record: Record) -> Vec<Record> {
        self.told = None; // what comes next is this one
        let mut old = std::mem::take(&mut self.redo);
        old.extend(self.add(record, true));
        old
    }

    /// Takes in what can be undone, or redone, next.
    #[must_use]
    pub fn add(&mut self, record: Record, can_be_undone: bool) -> Option<Record> {
        let list = if can_be_undone {
            &mut self.undo
        } else {
            &mut self.redo
        };
        list.push(record);
        (list.len() > STEPS_BACK).then(|| list.remove(0))
    }

    /// What is left of a job after another one has undone a part of it: cancelled, or skipped by the person.
    pub fn split(record: Record, folder: Option<&Path>, undone: &Record) -> Option<Record> {
        let (before, now) = (record.read().ok()?, undone.read().ok()?);
        let mut gone = HashSet::new();
        for step in now {
            match step {
                Step::Moved { from, .. } | Step::Recycled { from, .. } => gone.insert(from.0),
                // What an undo loses is what it had to delete for good.
                Step::Restored { at, .. } | Step::Lost { at } => gone.insert(at.0),
                Step::Tree {
                    from: Some(from),
                    whole: true,
                    ..
                } => gone.insert(from.0),
                _ => false,
            };
        }
        let journal = Journal::new(folder, record.kind);
        for step in before {
            let undone = match &step {
                Step::Made { at, .. } | Step::Tree { at, .. } | Step::Restored { at, .. } => {
                    gone.contains(&at.0)
                }
                Step::Moved { to, .. } => gone.contains(&to.0),
                Step::Recycled { from, .. } => gone.contains(&from.0),
                Step::Emptied { .. }
                | Step::Refilled { .. }
                | Step::Had { .. }
                | Step::Lost { .. }
                | Step::InS3 => false,
            };
            if !undone {
                journal.add(step);
            }
        }
        let job = record.job;
        record.remove();
        match journal.finish(job) {
            // What it replaced was said when the rest was undone.
            (Undoable::No, rest) => {
                rest.into_iter().for_each(Record::remove);
                None
            }
            (_, rest) => rest,
        }
    }
}

/// Why nothing of these steps can be taken back. `None` when something can.
pub(crate) fn no_undo(steps: &[Step], kind: JobKind, direction: Direction) -> Option<NoUndo> {
    let (mut lost, mut in_s3) = (0, false);
    for step in steps {
        match step {
            Step::Lost { .. } => lost += 1,
            Step::InS3 => in_s3 = true,
            Step::Had { .. } => {}
            _ => return None,
        }
    }
    let deletes = matches!(kind, JobKind::Recycle | JobKind::Delete);
    match lost {
        0 => in_s3.then_some(NoUndo::InS3),
        // An undo replaces nothing. What it couldn't put into the bin it has deleted.
        _ if deletes || direction == Direction::Redo => Some(NoUndo::Deleted),
        _ if in_s3 => Some(NoUndo::InS3),
        lost => Some(NoUndo::Replaced(lost)),
    }
}

/// A new folder that came from nowhere.
pub(crate) fn tree(at: Key, has: Content, top: bool) -> Step {
    Step::Tree {
        at,
        from: None,
        top,
        whole: false,
        has,
    }
}

pub(crate) fn emptied(at: Location, entry: &Entry) -> Step {
    Step::Emptied {
        at: Key(at),
        modified: entry.modified.filetime(),
        created: entry.created.filetime(),
        attrs: entry.attrs.bits(),
    }
}

/// The folder a [`Step::Emptied`] was.
pub(crate) fn emptied_entry(modified: i64, created: i64, attrs: u32) -> Entry {
    Entry {
        kind: Kind::Folder,
        modified: Time::from_filetime(modified),
        created: Time::from_filetime(created),
        attrs: Attrs::from_bits_truncate(attrs),
        ..Entry::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::testing::at;

    fn moved(from: &str, to: &str) -> Step {
        Step::Moved {
            from: Key(at(from)),
            to: Key(at(to)),
            is: Facts::File(5, 1_000),
        }
    }

    #[test]
    fn written_and_read_again() {
        let folder = tempfile::tempdir().unwrap();
        for place in [None, Some(folder.path())] {
            let journal = Journal::new(place, JobKind::Move);
            let mut has = Content::default();
            has.add(b"x", Facts::Link);
            let steps = [
                moved(r"C:\a%b", r"C:\\u{1F600}"),
                Step::Tree {
                    at: Key(at(r"C:\new")),
                    from: None,
                    top: true,
                    whole: false,
                    has,
                },
                emptied(at(r"C:\old"), &Entry::folder("old")),
                Step::Lost {
                    at: Key(at(r"C:\l")),
                },
            ];
            steps.iter().for_each(|step| journal.add(step.clone()));
            let (undoable, record) = journal.finish(JobId(7));
            assert_eq!(undoable, Undoable::Partly);
            assert_eq!(record.unwrap().read().unwrap(), steps);
        }
    }

    #[test]
    fn nothing_done_leaves_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let files = || fs::read_dir(folder.path()).unwrap().count();
        for place in [None, Some(folder.path())] {
            let (undoable, record) = Journal::new(place, JobKind::Delete).finish(JobId(1));
            assert!(undoable == Undoable::No && record.is_none());
            assert_eq!(files(), 0);
        }
    }

    #[test]
    fn what_cannot_be_undone_leaves_a_record() {
        let folder = tempfile::tempdir().unwrap();
        for place in [None, Some(folder.path())] {
            let journal = Journal::new(place, JobKind::Copy);
            let lost = |name| Step::Lost { at: Key(at(name)) };
            let steps = [lost(r"C:\1"), Step::InS3, lost(r"C:\2")];
            steps.iter().for_each(|step| journal.add(step.clone()));
            journal.add(Step::InS3); // once is enough
            let (undoable, record) = journal.finish(JobId(1));
            assert_eq!(undoable, Undoable::No);
            assert_eq!(record.unwrap().read().unwrap(), steps);
        }

        // The disk is full: what was done is known, and how to take it back isn't.
        let journal = Journal::new(Some(folder.path()), JobKind::Copy);
        journal.add(moved(r"C:\1", r"C:\2"));
        journal.0.lock().broken = true;
        let (undoable, record) = journal.finish(JobId(2));
        assert_eq!(undoable, Undoable::No);
        let why = record.and_then(|record| record.has_no_steps());
        assert_eq!(why, Some(NoUndo::NotWrittenDown));
    }

    #[test]
    fn why_nothing_can_be_undone() {
        use Direction::{Redo, Undo};
        let lost = || Step::Lost {
            at: Key(at(r"C:\l")),
        };
        for (steps, kind, direction, why) in [
            (vec![], JobKind::Copy, Undo, None),
            (
                vec![lost(), moved("C:\\1", "C:\\2")],
                JobKind::Move,
                Undo,
                None,
            ),
            (
                vec![lost(), lost()],
                JobKind::Copy,
                Undo,
                Some(NoUndo::Replaced(2)),
            ),
            (vec![lost()], JobKind::Recycle, Undo, Some(NoUndo::Deleted)),
            (vec![lost()], JobKind::Copy, Redo, Some(NoUndo::Deleted)),
            (
                vec![Step::InS3, lost()],
                JobKind::Copy,
                Undo,
                Some(NoUndo::InS3),
            ),
        ] {
            assert_eq!(no_undo(&steps, kind, direction), why, "{steps:?}");
        }
    }

    #[test]
    fn history_across_runs() {
        let folder = tempfile::tempdir().unwrap();
        let record = |kind, name: &str| {
            let journal = Journal::new(Some(folder.path()), kind);
            journal.add(moved(name, r"C:\to"));
            journal.finish(JobId(1)).1.unwrap()
        };
        let mut history = History::default();
        assert!(history.did(record(JobKind::Move, r"C:\1")).is_empty());
        assert!(history.did(record(JobKind::Rename, r"C:\2")).is_empty());
        assert!(history.did(record(JobKind::Copy, r"C:\3")).is_empty());
        for _ in 0..2 {
            let undone = history.undo.pop().unwrap();
            let mut redo = record(undone.kind, r"C:\undo");
            redo.mark(false);
            assert!(history.add(redo, false).is_none());
            undone.remove();
        }
        let kinds = |records: &[Record]| records.iter().map(|r| r.kind).collect::<Vec<_>>();
        let later = History::load(folder.path());
        for history in [&history, &later] {
            assert_eq!(kinds(&history.undo), [JobKind::Move]);
            assert_eq!(kinds(&history.redo), [JobKind::Copy, JobKind::Rename]);
        }

        // Something new ends the redo.
        let old = history.did(record(JobKind::NewFile, r"C:\4"));
        old.into_iter().for_each(Record::remove);
        assert!(history.redo.is_empty());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
        for n in 0..60 {
            let old = history.did(record(JobKind::Move, &format!(r"C:\{n}")));
            old.into_iter().for_each(Record::remove);
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), STEPS_BACK);
        History::forget(folder.path());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn changes_are_noticed() {
        let file = |size, seconds| {
            let mut entry = Entry::file("a", size);
            entry.modified = Time::from_unix(seconds, 0);
            entry
        };
        let facts = Facts::of(&file(5, 100));
        assert!(facts.fit(&file(5, 100)) && facts.fit(&file(5, 102)));
        assert!(!facts.fit(&file(6, 100)) && !facts.fit(&file(5, 103)));
        assert!(!facts.fit(&Entry::folder("a")));

        let content = |items: &[(&str, u64, i64)]| {
            let mut content = Content::default();
            for (name, size, seconds) in items {
                content.add(name.as_bytes(), Facts::of(&file(*size, *seconds)));
            }
            content
        };
        let before = content(&[("a", 1, 100), ("b", 2, 200)]);
        assert_eq!(before, content(&[("b", 2, 200), ("a", 1, 99)]));
        assert_ne!(before, content(&[("a", 1, 100)]));
        assert_ne!(before, content(&[("a", 1, 100), ("b", 3, 200)]));
        assert_ne!(before, content(&[("a", 1, 100), ("c", 2, 200)]));
    }
}
