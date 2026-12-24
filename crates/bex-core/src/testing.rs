//! A backend in memory for tests: file operations, archives, S3 and the UI can be tried without a disk, and with the
//! failures a real disk rarely produces on request.
//!
//! ```
//! use bex_core::{backend::Backend, error::ErrorKind, testing::{MemBackend, Op, at}};
//! use std::io::Write;
//!
//! let disk = MemBackend::new();
//! disk.add_file(&at(r"C:\docs\a.txt"), b"hello");
//! disk.fail(Op::Write, 2, ErrorKind::NoSpace); // the second write from now on
//!
//! let target = at(r"C:\docs\b.txt");
//! let mut sink = disk.open_write(&target, &Default::default()).unwrap();
//! assert!(sink.write(b"one").is_ok());
//! assert!(sink.write(b"two").is_err());
//! drop(sink); // was not committed
//! assert_eq!(disk.tree(), [r"C:\", r"C:\docs", r"C:\docs\a.txt"]);
//! ```

use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Read, Write},
    ops::{ControlFlow, Range},
    sync::Arc,
    time::Duration,
};

use parking_lot::{Condvar, Mutex};

use crate::{
    backend::{Backend, Caps, ListPlace, Meta, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, FileId, Kind, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::Cancel,
    location::Location,
};

/// Parses an address for a test.
///
/// # Panics
/// If the text is not a place.
pub fn at(text: &str) -> Location {
    Location::parse(text).unwrap_or_else(|e| panic!("{text}: {e:?}"))
}

/// The calls that can be counted, made to fail, or held up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// A call to [`Backend::list`] or [`Backend::list_from`], and each folder in [`Backend::walk`].
    List,
    /// Each batch within a listing, before it is handed out.
    Batch,
    /// A call to [`Backend::stat`].
    Stat,
    /// A call to [`Backend::open_read`].
    OpenRead,
    /// Each `read` of an open file.
    Read,
    /// A call to [`Backend::open_write`].
    OpenWrite,
    /// Each `write` to a [`Sink`].
    Write,
    /// A call to [`Sink::commit`].
    Commit,
    /// A call to [`Backend::create_dir`].
    CreateDir,
    /// A call to [`Backend::set_meta`].
    SetMeta,
    /// A call to [`Backend::delete`], and each item [`Backend::delete_many`] deletes.
    Delete,
    /// A call to [`Backend::rename`].
    Rename,
    /// A call to [`Backend::copy_native`].
    CopyNative,
}

/// Files and folders in memory, for any kind of location.
///
/// Behaves as a Windows disk does: a parent must exist, names of paths ignore case, a folder must be empty to be
/// deleted, a read-only item can't be deleted or replaced, and nothing can be renamed to another volume. Clones share
/// the content.
///
/// With [`Caps::list_limit`] set it lists in the order of the names and can go on where it stopped, as S3 does.
#[derive(Clone)]
pub struct MemBackend(Arc<Mutex<State>>);

struct State {
    caps: Caps,
    batch: usize,
    native_copy: bool,
    capacity: u64,
    /// By [`Location::folder_key`].
    nodes: BTreeMap<String, Node>,
    ids: u128,
    calls: HashMap<Op, usize>,
    faults: Vec<Fault>,
    refused: HashMap<String, ErrorKind>,
}

struct Node {
    location: Location,
    entry: Entry,
    data: Arc<Vec<u8>>,
    /// Keys, in the order things were added.
    children: Vec<String>,
}

struct Fault {
    op: Op,
    /// Calls until it strikes.
    left: usize,
    what: What,
}

enum What {
    Fail(ErrorKind),
    Panic,
    Stall(Arc<GateState>),
}

/// A call that waits. See [`MemBackend::stall`].
pub struct Gate(Arc<GateState>);

#[derive(Default)]
struct GateState {
    /// Whether the call has arrived, and whether it may go on.
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl GateState {
    fn hold(&self) {
        let mut state = self.state.lock();
        state.0 = true;
        self.changed.notify_all();
        self.changed.wait_while(&mut state, |(_, open)| !*open);
    }
}

impl Gate {
    /// Waits until a call is held at the gate.
    ///
    /// # Panics
    /// If none comes within ten seconds.
    pub fn wait(&self) {
        let mut state = self.0.state.lock();
        let timeout = self.0.changed.wait_while_for(
            &mut state,
            |(arrived, _)| !*arrived,
            Duration::from_secs(10),
        );
        assert!(!timeout.timed_out(), "no call arrived at the gate");
    }

    /// Lets the call go on. Dropping the gate does the same.
    pub fn release(&self) {
        self.0.state.lock().1 = true;
        self.0.changed.notify_all();
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.release();
    }
}

impl Default for MemBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MemBackend {
    /// An empty, writable place with room for everything. Folders above an added item, drives included, come into
    /// being with it.
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            caps: Caps {
                rename: true,
                set_times: true,
                write: true,
                ..Caps::default()
            },
            batch: 256,
            native_copy: false,
            capacity: u64::MAX,
            nodes: BTreeMap::new(),
            ids: 0,
            calls: HashMap::new(),
            faults: Vec::new(),
            refused: HashMap::new(),
        })))
    }

    /// What [`Backend::caps`] answers. `rename: false` also makes renaming `Unsupported`.
    pub fn set_caps(&self, caps: Caps) {
        self.0.lock().caps = caps;
    }

    /// How many entries a listing hands out at once. 256 to begin with.
    pub fn set_batch(&self, entries: usize) {
        self.0.lock().batch = entries.max(1);
    }

    /// Whether [`Backend::copy_native`] works. It doesn't to begin with.
    pub fn set_native_copy(&self, on: bool) {
        self.0.lock().native_copy = on;
    }

    /// Bytes that fit in all files together. Writing more gives `NoSpace`.
    pub fn set_capacity(&self, bytes: u64) {
        self.0.lock().capacity = bytes;
    }

    /// Adds a folder, and the ones above it. Does nothing if it is there.
    pub fn add_dir(&self, at: &Location) {
        self.0.lock().add_dir(at);
    }

    /// Adds a file, and the folders above it, or replaces its content.
    pub fn add_file(&self, at: &Location, data: impl Into<Vec<u8>>) {
        let mut state = self.0.lock();
        if let Some(parent) = above(at) {
            state.add_dir(&parent);
        }
        state.put_file(at, data.into(), None);
    }

    /// Changes attributes, times or the id of an item.
    ///
    /// # Panics
    /// If it isn't there.
    pub fn edit(&self, at: &Location, change: impl FnOnce(&mut Entry)) {
        change(
            &mut self
                .0
                .lock()
                .nodes
                .get_mut(&at.folder_key())
                .expect("the item exists")
                .entry,
        );
    }

    /// Makes one later call fail: the `nth` one from now on, starting at 1. Can be set for several calls.
    pub fn fail(&self, op: Op, nth: usize, kind: ErrorKind) {
        self.0.lock().faults.push(Fault {
            op,
            left: nth,
            what: What::Fail(kind),
        });
    }

    /// Makes one later call panic, like a bug would: the `nth` one from now on, starting at 1.
    pub fn panic(&self, op: Op, nth: usize) {
        self.0.lock().faults.push(Fault {
            op,
            left: nth,
            what: What::Panic,
        });
    }

    /// Holds up one later call, like a server that stopped answering: the `nth` one from now on, starting at 1.
    /// Cancelling doesn't free it, as it wouldn't free a real one.
    pub fn stall(&self, op: Op, nth: usize) -> Gate {
        let gate = Arc::new(GateState::default());
        self.0.lock().faults.push(Fault {
            op,
            left: nth,
            what: What::Stall(gate.clone()),
        });
        Gate(gate)
    }

    /// Makes every call about one item fail, like a locked file. `None` ends that.
    pub fn refuse(&self, at: &Location, kind: Option<ErrorKind>) {
        let mut state = self.0.lock();
        match kind {
            Some(kind) => state.refused.insert(at.folder_key(), kind),
            None => state.refused.remove(&at.folder_key()),
        };
    }

    /// How many calls of this sort there have been.
    pub fn calls(&self, op: Op) -> usize {
        self.0.lock().calls.get(&op).copied().unwrap_or(0)
    }

    /// The content of a file, if it is there. Not counted as a call.
    pub fn content(&self, at: &Location) -> Option<Vec<u8>> {
        let state = self.0.lock();
        let node = state.nodes.get(&at.folder_key())?;
        (!node.entry.kind.is_container()).then(|| node.data.to_vec())
    }

    /// The addresses of everything there is, sorted by the bytes of the text.
    pub fn tree(&self) -> Vec<String> {
        let mut all: Vec<_> = self
            .0
            .lock()
            .nodes
            .values()
            .map(|n| n.location.to_string())
            .collect();
        all.sort();
        all
    }

    /// Counts a call and does what was arranged for it.
    fn call(&self, op: Op, about: &[&Location]) -> Result<()> {
        let stall = {
            let mut state = self.0.lock();
            *state.calls.entry(op).or_default() += 1;
            state
                .faults
                .iter_mut()
                .filter(|f| f.op == op)
                .for_each(|f| f.left = f.left.saturating_sub(1));
            let struck = state.faults.iter().position(|f| f.op == op && f.left == 0);
            match struck.map(|at| state.faults.swap_remove(at).what) {
                Some(What::Fail(kind)) => return Err(Error::new(kind)),
                Some(What::Panic) => {
                    drop(state);
                    panic!("{op:?} panics, as arranged");
                }
                Some(What::Stall(gate)) => Some(gate),
                None => None,
            }
        };
        if let Some(gate) = stall {
            gate.hold();
        }
        let state = self.0.lock();
        for location in about {
            if let Some(kind) = state.refused.get(&location.folder_key()) {
                return Err(Error::new(*kind).at(location));
            }
        }
        Ok(())
    }
}

/// The folder above, unless that is another kind of place: This PC, or the disk an archive is on.
fn above(at: &Location) -> Option<Location> {
    at.parent().filter(|parent| parent.scheme() == at.scheme())
}

impl State {
    fn node(&self, at: &Location) -> Result<&Node> {
        self.nodes
            .get(&at.folder_key())
            .ok_or_else(|| Error::new(ErrorKind::NotFound).at(at))
    }

    fn next_id(&mut self) -> Option<FileId> {
        self.ids += 1;
        Some(FileId::new(self.ids))
    }

    fn insert(&mut self, at: &Location, entry: Entry, data: Vec<u8>) {
        let key = at.folder_key();
        if let Some(parent) = above(at).and_then(|parent| self.nodes.get_mut(&parent.folder_key()))
        {
            parent.children.push(key.clone());
        }
        self.nodes.insert(
            key,
            Node {
                location: at.clone(),
                entry,
                data: Arc::new(data),
                children: Vec::new(),
            },
        );
    }

    fn remove(&mut self, at: &Location) {
        let key = at.folder_key();
        self.nodes.remove(&key);
        if let Some(parent) = above(at).and_then(|parent| self.nodes.get_mut(&parent.folder_key()))
        {
            parent.children.retain(|child| *child != key);
        }
    }

    fn add_dir(&mut self, at: &Location) {
        if self.nodes.contains_key(&at.folder_key()) {
            return;
        }
        if let Some(parent) = above(at) {
            self.add_dir(&parent);
        }
        let now = Time::now();
        let kind = if above(at).is_none() && at.local().is_some() {
            Kind::Drive
        } else {
            Kind::Folder
        };
        let name = at.file_name().unwrap_or_else(|| at.title().as_str().into());
        let entry = Entry {
            modified: now,
            created: now,
            id: self.next_id(),
            ..Entry::new(name, kind)
        };
        self.insert(at, entry, Vec::new());
    }

    fn put_file(&mut self, at: &Location, data: Vec<u8>, modified: Option<Time>) {
        let now = Time::now();
        let modified = modified.unwrap_or(now);
        let id = self.next_id();
        if let Some(node) = self.nodes.get_mut(&at.folder_key()) {
            (node.entry.size, node.entry.modified, node.data) =
                (data.len() as u64, modified, Arc::new(data));
            // Another content is another version, where there are versions.
            if let Some(extra) = &mut node.entry.extra
                && extra.version.is_some()
            {
                Arc::make_mut(extra).version = Some(format!("{id:?}").into());
            }
            return;
        }
        let name = at.file_name().unwrap_or_else(|| at.title().as_str().into());
        let entry = Entry {
            modified,
            created: now,
            id,
            ..Entry::file(name, data.len() as u64)
        };
        self.insert(at, entry, data);
    }

    /// Whether a file can be put here.
    fn check_target(&self, at: &Location, replace: bool) -> Result<()> {
        if let Some(parent) = above(at) {
            self.node(&parent)?;
        }
        match self.nodes.get(&at.folder_key()) {
            Some(node) if !replace => Err(Error::new(ErrorKind::AlreadyExists).at(&node.location)),
            Some(node) if node.entry.kind.is_container() => {
                Err(Error::new(ErrorKind::AccessDenied).at(at))
            }
            Some(node) => node.check_writable(),
            None => Ok(()),
        }
    }

    fn used(&self) -> u64 {
        self.nodes.values().map(|n| n.data.len() as u64).sum()
    }

    fn children(&self, at: &Location) -> Result<Vec<Location>> {
        Ok(self
            .node(at)?
            .children
            .iter()
            .map(|key| self.nodes[key].location.clone())
            .collect())
    }
}

impl Node {
    fn check_writable(&self) -> Result<()> {
        if self.entry.attrs.contains(Attrs::READ_ONLY) {
            Err(Error::because(Reason::ReadOnly).at(&self.location))
        } else {
            Ok(())
        }
    }
}

fn volume(at: &Location) -> String {
    match at {
        Location::Local(path) => Location::Local(path.root()).folder_key(),
        Location::S3 { conn, bucket, .. } => format!("s3:{}/{bucket}", conn.as_str()),
        Location::Archive { file, .. } => file.folder_key(),
        Location::Home | Location::ThisPc => at.to_key(),
    }
}

impl Backend for MemBackend {
    fn caps(&self) -> Caps {
        self.0.lock().caps
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        VolumeKey::new(format!("mem:{}", volume(at)))
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.list_from(at, None, cancel, sink).map(drop)
    }

    fn list_from(
        &self,
        at: &Location,
        from: Option<&ListPlace>,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<Option<ListPlace>> {
        self.call(Op::List, &[at])?;
        let (entries, size) = {
            let state = self.0.lock();
            let node = state.node(at)?;
            if !node.entry.kind.is_container() {
                return Err(Error::from_windows(267).at(at)); // ERROR_DIRECTORY, as for a file on a disk
            }
            let mut children: Vec<_> = node.children.iter().collect();
            if state.caps.list_limit.is_some() {
                children.sort();
            }
            // By name and not by number: things can have come and gone since.
            let entries: Vec<_> = children
                .into_iter()
                .filter(|key| from.is_none_or(|from| key.as_str() > from.as_str()))
                .map(|key| (key.clone(), state.nodes[key].entry.clone()))
                .collect();
            (entries, state.batch)
        };
        let mut batches = entries.chunks(size).peekable();
        while let Some(batch) = batches.next() {
            cancel.check()?;
            self.call(Op::Batch, &[])?;
            if sink(batch.iter().map(|(_, entry)| entry.clone()).collect()).is_break() {
                let more = batches.peek().is_some() && self.caps().list_limit.is_some();
                let last = batch.last().filter(|_| more);
                return Ok(last.map(|(key, _)| ListPlace::new(key.as_str())));
            }
        }
        cancel.check().map(|()| None)
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        self.call(Op::Stat, &[at])?;
        Ok(self.0.lock().node(at)?.entry.clone())
    }

    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        self.call(Op::OpenRead, &[at])?;
        let state = self.0.lock();
        let node = state.node(at)?;
        if node.entry.kind.is_container() {
            return Err(Error::new(ErrorKind::AccessDenied).at(at));
        }
        let end = node.data.len();
        let range = range.map_or(0..end, |r| {
            (r.start.min(end as u64) as usize)..(r.end.min(end as u64) as usize)
        });
        Ok(Box::new(Reader {
            backend: self.clone(),
            data: node.data.clone(),
            range,
        }))
    }

    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.call(Op::OpenWrite, &[at])?;
        let state = self.0.lock();
        state.check_target(at, opt.replace)?;
        if opt
            .size_hint
            .is_some_and(|size| state.used().saturating_add(size) > state.capacity)
        {
            return Err(Error::new(ErrorKind::NoSpace).at(at));
        }
        Ok(Box::new(Writer {
            backend: self.clone(),
            at: at.clone(),
            opt: opt.clone(),
            data: Vec::new(),
        }))
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        self.call(Op::CreateDir, &[at])?;
        let mut state = self.0.lock();
        state.check_target(at, false)?;
        state.add_dir(at);
        Ok(())
    }

    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()> {
        self.call(Op::SetMeta, &[at])?;
        let mut state = self.0.lock();
        if !state.caps.set_times {
            return Err(Error::unsupported().at(at));
        }
        state.node(at)?;
        if let Some(node) = state.nodes.get_mut(&at.folder_key()) {
            let entry = &mut node.entry;
            entry.modified = meta.modified.unwrap_or(entry.modified);
            entry.created = meta.created.unwrap_or(entry.created);
            if let Some(attrs) = meta.attrs {
                entry.attrs = (entry.attrs - Meta::SETTABLE) | (attrs & Meta::SETTABLE);
            }
        }
        Ok(())
    }

    fn delete(&self, at: &Location) -> Result<()> {
        self.call(Op::Delete, &[at])?;
        let mut state = self.0.lock();
        let node = state.node(at)?;
        if !node.children.is_empty() {
            return Err(Error::from_windows(145).at(at)); // ERROR_DIR_NOT_EMPTY
        }
        node.check_writable()?;
        state.remove(at);
        Ok(())
    }

    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        fn delete(
            this: &MemBackend,
            at: &Location,
            cancel: &Cancel,
            progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
            failed: &mut Vec<(Location, Error)>,
        ) -> Result<()> {
            cancel.check()?;
            let before = failed.len();
            let children = this.0.lock().children(at);
            for child in children.unwrap_or_default() {
                delete(this, &child, cancel, progress, failed)?;
            }
            if failed.len() > before {
                return Ok(()); // it is not empty
            }
            match this.delete(at) {
                Ok(()) if progress(1, at).is_break() => return Err(Error::cancelled()),
                Ok(()) => {}
                Err(e) => failed.push((at.clone(), e)),
            }
            Ok(())
        }
        let mut failed = Vec::new();
        for item in items {
            delete(self, item, cancel, progress, &mut failed)?;
        }
        Ok(failed)
    }

    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()> {
        self.call(Op::Rename, &[from, to])?;
        let mut state = self.0.lock();
        if !state.caps.rename || volume(from) != volume(to) {
            return Err(Error::unsupported().at(from));
        }
        state.node(from)?;
        let (old, new) = (from.folder_key(), to.folder_key());
        if old != new {
            state.check_target(to, replace)?;
            if above(to).is_some_and(|mut folder| {
                loop {
                    match above(&folder) {
                        _ if folder.folder_key() == old => break true,
                        Some(up) => folder = up,
                        None => break false,
                    }
                }
            }) {
                return Err(Error::new(ErrorKind::InUse).at(from)); // into itself
            }
            state.remove(to);
        }
        let mut moves = vec![(from.clone(), to.clone())];
        while let Some((from, to)) = moves.pop() {
            for child in state.children(&from)? {
                let entry = &state.node(&child)?.entry;
                if let Some(target) = to.child(&entry.name, entry.kind) {
                    moves.push((child, target));
                }
            }
            let Some(node) = state.nodes.get(&from.folder_key()) else {
                continue;
            };
            let (mut entry, data) = (node.entry.clone(), node.data.to_vec());
            entry.name = to.file_name().unwrap_or(entry.name);
            // The children are not moved yet: they hang on to the entry that `insert` makes below.
            state.remove(&from);
            state.insert(&to, entry, data);
        }
        Ok(())
    }

    fn copy_native(
        &self,
        from: &Location,
        to: &Location,
        replace: bool,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        self.call(Op::CopyNative, &[from, to])?;
        let (data, modified) = {
            let state = self.0.lock();
            if !state.native_copy || from.scheme() != to.scheme() {
                return Err(Error::unsupported());
            }
            let node = state.node(from)?;
            state.check_target(to, replace)?;
            if state.used() + node.data.len() as u64 > state.capacity {
                return Err(Error::new(ErrorKind::NoSpace).at(to));
            }
            (node.data.to_vec(), node.entry.modified)
        };
        for done in [data.len() / 2, data.len()] {
            cancel.check()?;
            if progress(done as u64).is_break() {
                return Err(Error::cancelled());
            }
        }
        self.0.lock().put_file(to, data, Some(modified));
        Ok(())
    }
}

struct Reader {
    backend: MemBackend,
    data: Arc<Vec<u8>>,
    range: Range<usize>,
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.backend.call(Op::Read, &[])?;
        let from = &self.data[self.range.start..self.range.end.max(self.range.start)];
        let count = from.len().min(buffer.len());
        buffer[..count].copy_from_slice(&from[..count]);
        self.range.start += count;
        Ok(count)
    }
}

struct Writer {
    backend: MemBackend,
    at: Location,
    opt: WriteOpts,
    data: Vec<u8>,
}

impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.backend.call(Op::Write, &[&self.at])?;
        let state = self.backend.0.lock();
        if state.used() + (self.data.len() + data.len()) as u64 > state.capacity {
            return Err(Error::new(ErrorKind::NoSpace).at(&self.at).into());
        }
        self.data.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for Writer {
    fn commit(self: Box<Self>) -> Result<()> {
        self.backend.call(Op::Commit, &[&self.at])?;
        let mut state = self.backend.0.lock();
        state.check_target(&self.at, self.opt.replace)?;
        state.put_file(&self.at, self.data, self.opt.modified);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::ConnId;

    fn kind<T>(result: Result<T>) -> ErrorKind {
        result.err().expect("should fail").kind()
    }

    fn write(disk: &MemBackend, to: &str, data: &[u8], replace: bool) -> Result<()> {
        let mut sink = disk.open_write(
            &at(to),
            &WriteOpts {
                replace,
                ..Default::default()
            },
        )?;
        sink.write_all(data)?;
        sink.commit()
    }

    #[test]
    fn reads_and_writes() {
        let disk = MemBackend::new();
        disk.add_dir(&at(r"C:\a"));
        write(&disk, r"C:\a\x.txt", b"0123456789", false).unwrap();
        assert_eq!(disk.content(&at(r"c:\A\X.TXT")).unwrap(), b"0123456789");
        for (range, want) in [
            (None, "0123456789"),
            (Some(2..5), "234"),
            (Some(8..99), "89"),
            (Some(20..30), ""),
        ] {
            let mut text = String::new();
            disk.open_read(&at(r"C:\a\x.txt"), range)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, want);
        }
        assert_eq!(
            kind(write(&disk, r"C:\a\x.txt", b"", false)),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            kind(write(&disk, r"C:\nope\x.txt", b"", false)),
            ErrorKind::NotFound
        );
        write(&disk, r"C:\a\x.txt", b"new", true).unwrap();
        assert_eq!(disk.stat(&at(r"C:\a\x.txt")).unwrap().size, 3);
        assert_eq!(
            kind(disk.open_read(&at(r"C:\a"), None)),
            ErrorKind::AccessDenied
        );
        assert_eq!(kind(disk.stat(&at(r"C:\b"))), ErrorKind::NotFound);
    }

    #[test]
    fn lists_in_batches_and_can_be_stopped() {
        let disk = MemBackend::new();
        (0..10).for_each(|i| disk.add_file(&at(&format!(r"C:\f\{i}")), []));
        disk.set_batch(4);
        let cancel = Cancel::new();
        let mut sizes = Vec::new();
        disk.list(&at(r"C:\f"), &cancel, &mut |b| {
            sizes.push(b.len());
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(sizes, [4, 4, 2]);
        disk.list(&at(r"C:\f"), &cancel, &mut |_| ControlFlow::Break(()))
            .unwrap();
        assert_eq!((disk.calls(Op::List), disk.calls(Op::Batch)), (2, 4));
        let mut stop = |_| {
            cancel.cancel();
            ControlFlow::Continue(())
        };
        assert_eq!(
            kind(disk.list(&at(r"C:\f"), &cancel, &mut stop)),
            ErrorKind::Cancelled
        );
        let error = disk
            .list(&at(r"C:\f\1"), &Cancel::new(), &mut |_| {
                ControlFlow::Continue(())
            })
            .unwrap_err();
        assert_eq!(error.code(), Some(267));
    }

    #[test]
    fn deletes_and_renames() {
        let disk = MemBackend::new();
        disk.add_file(&at(r"C:\a\b\c.txt"), b"c");
        disk.add_file(&at(r"C:\a\d.txt"), b"d");
        disk.add_dir(&at(r"D:\"));
        assert_eq!(disk.delete(&at(r"C:\a")).unwrap_err().code(), Some(145));
        assert_eq!(
            kind(disk.rename(&at(r"C:\a"), &at(r"D:\a"), false)),
            ErrorKind::Unsupported
        );
        assert_eq!(
            kind(disk.rename(&at(r"C:\a"), &at(r"C:\a\b\a"), false)),
            ErrorKind::InUse
        );
        assert_eq!(
            kind(disk.rename(&at(r"C:\a\d.txt"), &at(r"C:\a\b"), true)),
            ErrorKind::AccessDenied
        );

        let id = disk.stat(&at(r"C:\a\b\c.txt")).unwrap().id;
        disk.rename(&at(r"C:\a"), &at(r"C:\A2"), false).unwrap();
        assert_eq!(
            disk.tree(),
            [
                r"C:\",
                r"C:\A2",
                r"C:\A2\b",
                r"C:\A2\b\c.txt",
                r"C:\A2\d.txt",
                r"D:\"
            ]
        );
        assert_eq!(disk.stat(&at(r"C:\a2\b\c.txt")).unwrap().id, id);
        disk.rename(&at(r"C:\A2\d.txt"), &at(r"C:\A2\D.txt"), false)
            .unwrap();
        assert_eq!(
            disk.stat(&at(r"C:\a2\d.txt")).unwrap().name.display(),
            "D.txt"
        );

        disk.edit(&at(r"C:\A2\d.txt"), |e| e.attrs |= Attrs::READ_ONLY);
        let mut gone = Vec::new();
        let mut progress = |count: u64, last: &Location| {
            gone.push((count, last.to_string()));
            ControlFlow::Continue(())
        };
        let failed = disk
            .delete_many(&[at(r"C:\A2")], &Cancel::new(), &mut progress)
            .unwrap();
        assert_eq!(
            gone,
            [(1, r"C:\A2\b\c.txt".to_owned()), (1, r"C:\A2\b".to_owned())]
        );
        assert_eq!(failed.len(), 1);
        assert_eq!(
            (&failed[0].0, failed[0].1.kind()),
            (&at(r"C:\A2\D.txt"), ErrorKind::AccessDenied)
        );
        assert_eq!(disk.tree(), [r"C:\", r"C:\A2", r"C:\A2\D.txt", r"D:\"]);

        // "Change it anyway": take the attribute away, and it goes like any other.
        assert_eq!(failed[0].1.reason(), Some(Reason::ReadOnly));
        let error = write(&disk, r"C:\A2\D.txt", b"x", true).unwrap_err();
        assert_eq!(error.reason(), Some(Reason::ReadOnly));
        let meta = Meta {
            attrs: Some(Attrs::HIDDEN | Attrs::REPARSE_POINT),
            ..Default::default()
        };
        disk.set_meta(&at(r"C:\A2\D.txt"), &meta).unwrap();
        let entry = disk.stat(&at(r"C:\A2\D.txt")).unwrap();
        assert_eq!(entry.attrs, Attrs::HIDDEN, "only what can be set");
        disk.delete(&at(r"C:\A2\D.txt")).unwrap();
        let stop = &mut |_: u64, _: &Location| ControlFlow::Break(());
        assert_eq!(
            kind(disk.delete_many(&[at(r"C:\A2"), at(r"D:\")], &Cancel::new(), stop)),
            ErrorKind::Cancelled
        );
        assert_eq!(disk.tree(), [r"C:\", r"D:\"]);
    }

    #[test]
    fn lists_in_parts() {
        let store = MemBackend::new();
        let folder = at("s3://b/x/");
        (0..10).for_each(|i| store.add_file(&at(&format!("s3://b/x/{i}")), []));
        store.set_batch(4);
        let part = |from: Option<&ListPlace>| {
            let mut names = String::new();
            let next = store.list_from(&folder, from, &Cancel::new(), &mut |batch| {
                names.extend(batch.iter().map(|e| e.name.display().into_owned()));
                ControlFlow::Break(())
            });
            (names, next.unwrap())
        };
        assert_eq!(part(None).1, None, "without a limit there is no going on");
        store.set_caps(Caps {
            list_limit: Some(4),
            ..store.caps()
        });
        let (names, next) = part(None);
        assert_eq!(names, "0123");
        // What happens in between doesn't move the place.
        store.delete(&at("s3://b/x/1")).unwrap();
        store.add_file(&at("s3://b/x/35"), []);
        let (names, next) = part(next.as_ref());
        assert_eq!(names, "35456");
        assert_eq!(part(next.as_ref()), ("789".into(), None));
    }

    #[test]
    fn walks_through_everything() {
        let disk = MemBackend::new();
        for file in [
            r"C:\t\1",
            r"C:\t\a\2",
            r"C:\t\a\b\3",
            r"C:\t\c\4",
            r"C:\t\link\5",
        ] {
            disk.add_file(&at(file), []);
        }
        disk.edit(&at(r"C:\t\link"), |e| e.attrs |= Attrs::JUNCTION);
        disk.refuse(&at(r"C:\t\c"), Some(ErrorKind::AccessDenied));
        let top = at(r"C:\t");
        let mut seen = Vec::new();
        let walk = |stop_at: usize, seen: &mut Vec<String>| {
            disk.walk(&top, &Cancel::new(), &mut |folder, entries| {
                let below = folder.names_below(&top).unwrap();
                let below: Vec<_> = below.iter().map(|n| n.display()).collect();
                seen.push(match entries {
                    Ok(entries) => {
                        let names: Vec<_> = entries.iter().map(|e| e.name.display()).collect();
                        format!("{}: {}", below.join("/"), names.join(" "))
                    }
                    Err(e) => format!("{}: {:?}", below.join("/"), e.kind()),
                });
                match seen.len() == stop_at {
                    true => ControlFlow::Break(()),
                    false => ControlFlow::Continue(()),
                }
            })
        };
        walk(0, &mut seen).unwrap();
        assert_eq!(
            seen,
            [": 1 a c link", "a: 2 b", "a/b: 3", "c: AccessDenied"]
        );
        seen.clear();
        walk(2, &mut seen).unwrap();
        assert_eq!(seen.len(), 2);
        disk.refuse(&top, Some(ErrorKind::Offline));
        assert_eq!(kind(walk(0, &mut seen)), ErrorKind::Offline);
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn reads_only_the_version_it_was_told() {
        let store = MemBackend::new();
        let key = at("s3://b/x");
        store.add_file(&key, b"one");
        store.edit(&key, |e| {
            e.extra = Some(Arc::new(crate::entry::Extra {
                version: Some("v1".into()),
                ..Default::default()
            }))
        });
        assert!(store.open_version(&key, "v1", Some(0..1)).is_ok());
        store.add_file(&key, b"two");
        assert_eq!(
            kind(store.open_version(&key, "v1", Some(1..3))),
            ErrorKind::Changed
        );
        let now = store.stat(&key).unwrap().extra.unwrap();
        assert!(
            store
                .open_version(&key, now.version.as_deref().unwrap(), None)
                .is_ok()
        );
    }

    #[test]
    fn fails_stalls_and_fills_up() {
        let disk = MemBackend::new();
        disk.add_dir(&at(r"C:\"));
        disk.fail(Op::Stat, 2, ErrorKind::Offline);
        assert!(disk.stat(&at(r"C:\")).is_ok());
        assert_eq!(kind(disk.stat(&at(r"C:\"))), ErrorKind::Offline);
        assert!(disk.stat(&at(r"C:\")).is_ok());

        disk.set_capacity(10);
        write(&disk, r"C:\8", &[0; 8], false).unwrap();
        assert_eq!(
            kind(write(&disk, r"C:\3", &[0; 3], false)),
            ErrorKind::NoSpace
        );
        assert_eq!(disk.tree(), [r"C:\", r"C:\8"]);

        disk.refuse(&at(r"C:\8"), Some(ErrorKind::InUse));
        assert_eq!(kind(disk.delete(&at(r"C:\8"))), ErrorKind::InUse);
        disk.refuse(&at(r"C:\8"), None);

        let gate = disk.stall(Op::Delete, 1);
        std::thread::scope(|scope| {
            let call = scope.spawn(|| disk.delete(&at(r"C:\8")));
            gate.wait();
            assert!(!call.is_finished());
            assert_eq!(disk.tree().len(), 2);
            gate.release();
            call.join().unwrap().unwrap();
        });
        assert_eq!(disk.tree(), [r"C:\"]);
    }

    #[test]
    fn copies_natively_when_asked_to() {
        let disk = MemBackend::new();
        disk.add_file(&at(r"C:\a"), vec![7; 100]);
        let copy_to = |replace: bool, stop: bool| {
            let mut seen = Vec::new();
            let mut progress = |n| {
                seen.push(n);
                if stop {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let (from, to) = (at(r"C:\a"), at(r"C:\b"));
            let result = disk.copy_native(&from, &to, replace, &Cancel::new(), &mut progress);
            (result, seen)
        };
        let copy = |stop| copy_to(false, stop);
        assert_eq!(kind(copy(false).0), ErrorKind::Unsupported);
        disk.set_native_copy(true);
        assert_eq!(kind(copy(true).0), ErrorKind::Cancelled);
        assert_eq!(disk.content(&at(r"C:\b")), None);
        assert_eq!(copy(false).1, [50, 100]);
        assert_eq!(disk.content(&at(r"C:\b")).unwrap(), [7; 100]);
        assert_eq!(kind(copy(false).0), ErrorKind::AlreadyExists);
        disk.add_file(&at(r"C:\a"), vec![8; 10]);
        copy_to(true, false).0.unwrap();
        assert_eq!(disk.content(&at(r"C:\b")).unwrap(), [8; 10]);
    }

    #[test]
    fn other_kinds_of_places() {
        let store = MemBackend::new();
        let key = at("s3://bucket/a/b.txt").with_conn(&ConnId::new("work"));
        store.add_file(&key, b"x");
        assert_eq!(
            store.stat(&key.parent().unwrap()).unwrap().name.display(),
            "a"
        );
        store.add_file(&at(r"C:\x.zip\in\y.txt"), b"y");
        assert_eq!(store.tree().last().unwrap(), "s3://bucket/a/b.txt");
        assert_eq!(
            store.volume(&at(r"C:\x.zip\in\y.txt")),
            store.volume(&at(r"C:\x.zip\"))
        );
    }
}
