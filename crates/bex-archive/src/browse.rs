//! An archive as a folder: the read-only [`Backend`] behind [`Location::Archive`].

use std::{
    io::Read,
    mem,
    ops::{ControlFlow, Range},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, Caps, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::Location,
    name::Name,
};
use bex_platform::Secret;
use parking_lot::{Mutex, MutexGuard};

use crate::{
    archives::ArchiveInfo,
    contents::Contents,
    extract::UNPACKED_COPY,
    known::Known,
    names::Encoding,
    opened::{self, Index, Opened},
    source::{self, Source},
    tree::{FolderId, Node, TOP},
};

/// One archive file that is being looked at.
pub(crate) struct Browsed {
    file: Location,
    /// Of the disk, bucket or archive that the file is in.
    backend: Arc<dyn Backend>,
    known: Weak<Known>,
    chosen: Mutex<Chosen>,
    /// Locked while the list of files is being read, so that it is read once.
    state: Mutex<State>,
}

/// What the person told us about this archive.
#[derive(Clone, Default)]
pub(crate) struct Chosen {
    pub password: Option<Secret>,
    pub encoding: Option<Encoding>,
}

#[derive(Default)]
struct State {
    /// The file's size and time when the index was made.
    stamp: (u64, Time),
    index: Option<Arc<Index>>,
    /// Kept only where that doesn't hold a file on somebody's disk open: a file in S3, and one that was taken out of
    /// another archive.
    source: Option<Arc<dyn Source>>,
    /// When somebody last looked at it.
    used: Option<Instant>,
    /// Stays when the rest is put away: a menu needs it, and it is small.
    info: Option<ArchiveInfo>,
}

/// Rows go out together, up to this many, and before anybody notices a pause.
const ROWS: usize = 2048;
const PAUSE: Duration = Duration::from_millis(50);

impl Browsed {
    pub fn new(file: Location, backend: Arc<dyn Backend>, known: Weak<Known>) -> Self {
        Self {
            file,
            backend,
            known,
            chosen: Mutex::default(),
            state: Mutex::default(),
        }
    }

    pub fn file(&self) -> &Location {
        &self.file
    }

    pub fn chosen(&self) -> Chosen {
        self.chosen.lock().clone()
    }

    pub fn set_password(&self, password: Option<Secret>) {
        self.chosen.lock().password = password;
    }

    /// Some files need a password, and nobody has given one.
    pub fn is_locked(&self) -> bool {
        self.info().is_some_and(|info| info.encrypted) && self.chosen.lock().password.is_none()
    }

    /// Keeps a password if it opens the archive. Otherwise the one before stays, and the error is `Auth`. Blocks.
    pub fn unlock(&self, password: Secret, cancel: &Cancel) -> Result<()> {
        let before = self.chosen.lock().password.replace(password.clone());
        // The list of files can be packed with the password as well, so opening it is the first test.
        let opened = self.open(true, cancel, &mut |_| {});
        let tested = opened.and_then(|opened| opened.check_password(Some(&password), cancel));
        if tested.is_err() {
            self.chosen.lock().password = before;
        }
        tested.map_err(|e| e.or_at(&self.file))
    }

    /// Names are read again with the next listing.
    pub fn set_encoding(&self, encoding: Option<Encoding>) {
        let mut chosen = self.chosen.lock();
        if chosen.encoding != encoding {
            chosen.encoding = encoding;
            drop(chosen);
            self.state.lock().index = None;
        }
    }

    /// What is known without looking at the file. Doesn't wait while the list is being read.
    pub fn info(&self) -> Option<ArchiveInfo> {
        self.state.try_lock()?.info.clone()
    }

    /// Bytes on the disk for temporary files, or in memory if they are few.
    pub fn copied(&self) -> u64 {
        let Some(state) = self.state.try_lock() else {
            return 0;
        };
        let unpacked = state
            .index
            .as_ref()
            .and_then(|index| index.unpacked.as_ref());
        let taken_out = state.source.as_ref();
        let taken_out = taken_out.filter(|_| matches!(self.file, Location::Archive { .. }));
        let sources = unpacked.into_iter().chain(taken_out);
        sources.map(|source| source.len()).sum()
    }

    /// When it was used last. `None` if nothing is kept.
    pub fn unused_since(&self) -> Option<Instant> {
        match self.state.try_lock() {
            Some(state) => state.used.filter(|_| state.index.is_some()),
            None => Some(Instant::now()), // it is being read
        }
    }

    /// Lets go of what takes room and can be made again. Not while somebody is reading the list.
    pub fn put_away(&self) {
        if let Some(mut state) = self.state.try_lock() {
            let info = state.info.take();
            *state = State {
                info,
                ..State::default()
            };
        }
    }

    /// For an extraction: the open archive, if the list of files is known and still right.
    pub fn known(&self, cancel: &Cancel) -> Option<Opened> {
        let mut state = self.lock(cancel).ok()?;
        state.index.as_ref()?;
        let stat = self.backend.stat(&self.file).ok()?;
        if state.stamp != (stat.size, stat.modified) {
            return None;
        }
        self.reopen(&mut state, cancel).ok()?
    }

    fn lock(&self, cancel: &Cancel) -> Result<MutexGuard<'_, State>> {
        loop {
            cancel.check()?;
            if let Some(state) = self.state.try_lock_for(PAUSE) {
                return Ok(state);
            }
        }
    }

    /// The archive with its known index. `None` if there is none or it belongs to another version of the file.
    fn reopen(&self, state: &mut State, cancel: &Cancel) -> Result<Option<Opened>> {
        let Some(index) = state.index.clone() else {
            return Ok(None);
        };
        let source = match &state.source {
            Some(source) => source.clone(),
            None => source::open(&self.backend, &self.file, || self.room(), cancel)?,
        };
        if source.len() != index.packed {
            return Ok(None);
        }
        state.used = Some(Instant::now());
        Ok(Some(Opened::new(source, index)))
    }

    /// Opens the archive, and reads its list of files if it isn't known. With `check`, also if the file has changed.
    fn open(
        &self,
        check: bool,
        cancel: &Cancel,
        progress: &mut dyn FnMut(&Contents),
    ) -> Result<Opened> {
        let mut state = self.lock(cancel)?;
        let mut stat = None;
        if check || state.index.is_none() {
            let now = self.backend.stat(&self.file)?;
            if state.stamp != (now.size, now.modified) {
                *state = State::default();
            }
            stat = Some(now);
        }
        if let Some(opened) = self.reopen(&mut state, cancel)? {
            return Ok(opened);
        }
        let stat = match stat {
            Some(stat) => stat,
            None => self.backend.stat(&self.file)?,
        };
        *state = State::default();
        let source = source::open(&self.backend, &self.file, || self.room(), cancel)?;
        let chosen = self.chosen();
        let name = self.file.file_name().unwrap_or_else(|| Name::from(""));
        let opened = opened::open(
            source.clone(),
            &name.display(),
            chosen.password.as_ref(),
            chosen.encoding,
            cancel,
        )?
        .unpack_tar(
            chosen.encoding,
            || UNPACKED_COPY.min(self.room()),
            cancel,
            progress,
        )?;
        *state = State {
            stamp: (stat.size, stat.modified),
            index: Some(opened.index.clone()),
            source: (!matches!(self.file, Location::Local(_))).then_some(source),
            used: Some(Instant::now()),
            info: Some(info(&opened.index)),
        };
        drop(state);
        if let Some(known) = self.known.upgrade() {
            known.has_new();
        }
        Ok(opened)
    }

    fn room(&self) -> u64 {
        self.known.upgrade().map_or(u64::MAX, |known| known.room())
    }
}

fn info(index: &Index) -> ArchiveInfo {
    let contents = &index.contents;
    ArchiveInfo {
        format: index.format,
        encrypted: contents.encrypted,
        encoding: contents.encoding,
        incomplete: contents.incomplete,
        files: contents.tree.items.len() as u64,
        folders: contents.tree.folders.len() as u64 - 1,
        bytes: contents.tree.bytes,
        problems: contents.problems.list.clone(),
    }
}

/// The path inside the archive. The errors of wrong calls are the ones of a missing file.
fn inner(at: &Location) -> Result<&str> {
    match at {
        Location::Archive { inner, .. } => Ok(inner),
        _ => Err(ErrorKind::NotFound.into()),
    }
}

fn find(opened: &Opened, at: &Location) -> Result<Node> {
    opened
        .tree()
        .find(inner(at)?)
        .ok_or_else(|| ErrorKind::NotFound.into())
}

/// Sends the rows of one folder, while the list is still being read and afterwards.
struct Rows<'a> {
    path: &'a str,
    folder: Option<FolderId>,
    /// How much of the tree has been looked at.
    folders: usize,
    items: usize,
    ready: Vec<Entry>,
    last: Instant,
    sink: &'a mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    stop: bool,
}

impl Rows<'_> {
    /// Looks at what is new in the tree.
    fn update(&mut self, contents: &Contents) {
        let tree = &contents.tree;
        if self.folder.is_none() && self.folders < tree.folders.len() {
            match tree.find(self.path) {
                // Nothing could be in it before it was there.
                Some(Node::Folder(id)) => self.folder = Some(id),
                _ => {
                    (self.folders, self.items) = (tree.folders.len(), tree.items.len());
                    return;
                }
            }
        }
        let Some(folder) = self.folder else {
            self.items = tree.items.len();
            return;
        };
        let new = tree.folders.iter().enumerate().skip(self.folders.max(1));
        let new_folders = new.filter(|(_, new)| new.parent == folder);
        let nodes = new_folders.map(|(id, _)| Node::Folder(id as FolderId));
        self.ready.extend(nodes.map(|node| tree.entry(node)));
        let new = tree.items.iter().enumerate().skip(self.items);
        let nodes = new.filter(|(_, new)| new.folder == folder);
        self.ready
            .extend(nodes.map(|(id, _)| tree.entry(Node::Item(id as u32))));
        (self.folders, self.items) = (tree.folders.len(), tree.items.len());
        if self.ready.len() >= ROWS || (!self.ready.is_empty() && self.last.elapsed() > PAUSE) {
            self.send();
        }
    }

    fn send(&mut self) {
        if !self.stop && !self.ready.is_empty() {
            self.stop = (self.sink)(mem::take(&mut self.ready)).is_break();
            self.last = Instant::now();
        }
    }
}

impl Backend for Browsed {
    fn caps(&self) -> Caps {
        let of_file = self.backend.caps();
        Caps {
            seek_penalty: of_file.seek_penalty,
            remote: of_file.remote,
            ..Caps::default()
        }
    }

    fn volume(&self, _: &Location) -> VolumeKey {
        VolumeKey::new(format!("archive:{}", self.file.to_key()))
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        let path = inner(at)?;
        // A cancelled listing of a large packed tar should end the unpacking, and so should a sink that has enough.
        // But nobody but us may set the caller's flag, so the second one waits for the end of the list.
        let mut rows = Rows {
            path,
            folder: path.is_empty().then_some(TOP),
            folders: 0,
            items: 0,
            ready: Vec::new(),
            last: Instant::now(),
            sink,
            stop: false,
        };
        let mut streamed = false;
        let opened = self.open(true, cancel, &mut |contents| {
            streamed = true;
            rows.update(contents);
        });
        let opened = opened.map_err(|e| e.or_at(&self.file))?;
        if streamed {
            rows.update(&opened.index.contents);
            rows.send();
            return match rows.folder {
                Some(_) => Ok(()),
                None => Err(Error::from(ErrorKind::NotFound).at(at)),
            };
        }
        let tree = opened.tree();
        let Node::Folder(folder) = find(&opened, at).map_err(|e| e.at(at))? else {
            // A file of an archive, opened like a folder: that is an archive inside this one if it is anything, and
            // then it is somebody else's location.
            return Err(Error::unsupported().at(at));
        };
        let mut children = tree.children(folder).peekable();
        while children.peek().is_some() {
            cancel.check()?;
            let batch = children.by_ref().take(ROWS);
            if sink(batch.map(|node| tree.entry(node)).collect()).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        let path = inner(at)?;
        if path.is_empty() {
            // The archive itself, as the folder that it is from here.
            let file = self.backend.stat(&self.file)?;
            return Ok(Entry {
                modified: file.modified,
                created: file.created,
                attrs: file.attrs | Attrs::DIRECTORY,
                ..Entry::folder(file.name)
            });
        }
        let opened = self.open(false, &Cancel::new(), &mut |_| {});
        let opened = opened.map_err(|e| e.or_at(&self.file))?;
        let node = find(&opened, at).map_err(|e| e.at(at))?;
        Ok(opened.tree().entry(node))
    }

    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        let opened = self.open(false, &Cancel::new(), &mut |_| {});
        let opened = opened.map_err(|e| e.or_at(&self.file))?;
        match find(&opened, at).map_err(|e| e.at(at))? {
            Node::Item(id) => {
                let password = self.chosen().password;
                opened
                    .open_read(id, range, password.as_ref())
                    .map_err(|e| e.or_at(at))
            }
            Node::Folder(_) => Err(Error::from(ErrorKind::AccessDenied).at(at)),
        }
    }

    fn open_write(&self, at: &Location, _: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        Err(Error::unsupported().at(at))
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        Err(Error::unsupported().at(at))
    }

    fn delete(&self, at: &Location) -> Result<()> {
        Err(Error::unsupported().at(at))
    }

    fn delete_many(
        &self,
        _: &[Location],
        _: &Cancel,
        _: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        Err(Error::unsupported().at(&self.file))
    }
}
