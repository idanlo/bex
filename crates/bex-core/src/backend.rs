//! The interface every kind of storage implements.

use std::{
    collections::HashMap,
    io::{Read, Write},
    ops::{ControlFlow, Range},
    sync::Arc,
};

use parking_lot::RwLock;

use crate::{
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::{Location, Scheme},
};

/// Takes what [`Backend::walk`] finds: a folder, and some of the items in it or why it can't be read.
pub type WalkSink<'a> = dyn FnMut(&Arc<Location>, Result<Vec<Entry>>) -> ControlFlow<()> + 'a;

/// A place that holds files: disks and shares, S3, an archive.
///
/// **Every method blocks**, also the ones that look quick: a dead share can hold any of them for a minute. Call them on
/// a worker thread, never on the UI thread. For listing into a view, [`DirEngine`](crate::dir::DirEngine) does that.
///
/// Implementations are asked only about locations of their own [`Scheme`] and answer others with `Unsupported`.
pub trait Backend: Send + Sync {
    /// What can be done here. The UI shows and hides commands by it.
    fn caps(&self) -> Caps;

    /// The volume the item itself is on, or would be created on. See [`VolumeKey`].
    fn volume(&self, at: &Location) -> VolumeKey;

    /// Whether transfers that are under way here can't reach their server right now and are trying again by themselves.
    /// They can do that for half a minute without a word, and somebody is watching. Quick, unlike everything else here:
    /// may be called on the UI thread.
    fn is_out_of_reach(&self) -> bool {
        false
    }

    /// Lists a folder in batches, in whatever order the storage gives them.
    ///
    /// The first batch goes out as early as possible, even if it is small. `Break` from the sink ends the listing with
    /// `Ok`. A set `cancel` ends it with `Cancelled`; it is checked between batches. After an error, the entries that
    /// were already delivered are still good.
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()>;

    /// The same with a buffer that the caller keeps from folder to folder, for going through tens of thousands of them.
    /// What is in it means nothing to anybody else, and a backend that needs none ignores it.
    fn list_with(
        &self,
        at: &Location,
        buffer: &mut Vec<u64>,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        let _ = buffer;
        self.list(at, cancel, sink)
    }

    /// Lists a folder from where an earlier call stopped, or from the top. For places where one folder can hold
    /// millions of items; elsewhere this is [`list`](Self::list), and nothing can be continued.
    ///
    /// Works like `list`, and returns where to go on: `Some` when the sink said `Break` and there is more, `None` when
    /// everything was delivered. The next call starts right behind the last batch, so no item comes twice and none is
    /// left out. A place holds nothing open: it can be used much later, or never.
    ///
    /// A backend that sets [`Caps::list_limit`] must implement this. The directory model says `Break` after **every**
    /// batch there, so that it can go on after a failure or a stop without reading anything twice. A batch should
    /// therefore be everything the server gave in one answer.
    fn list_from(
        &self,
        at: &Location,
        from: Option<&ListPlace>,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<Option<ListPlace>> {
        if from.is_some() {
            return Err(Error::unsupported());
        }
        self.list(at, cancel, sink).map(|()| None)
    }

    /// Lists everything below a folder, however deep: for searching it, measuring it or copying it.
    ///
    /// The sink gets the folder that the entries are in, and a part of its content. A folder is an entry in its parent
    /// before anything inside it is delivered. Links are entries too, and are never followed: they can lead in
    /// circles. A folder that can't be read is an `Err` for the sink and doesn't end the walk; only `at` itself does.
    /// `Break` ends it with `Ok`, `cancel` with `Cancelled`.
    ///
    /// The order is whatever is cheapest, so this is not for showing nearby things first. The default goes through the
    /// folders one at a time with `list`. S3 overrides it, because it can list a million keys below a prefix without
    /// asking about each folder. For the path of a folder below `at` see [`Location::names_below`].
    fn walk(&self, at: &Location, cancel: &Cancel, sink: &mut WalkSink<'_>) -> Result<()> {
        let mut waiting = vec![Arc::new(at.clone())];
        let mut top = true;
        while let Some(folder) = waiting.pop() {
            cancel.check()?;
            let (first, mut stop) = (waiting.len(), false);
            let result = self.list(&folder, cancel, &mut |entries| {
                let inside = entries
                    .iter()
                    .filter(|e| e.kind.is_container() && !e.attrs.is_link())
                    .filter_map(|e| folder.child(&e.name, e.kind).map(Arc::new));
                waiting.extend(inside);
                let flow = sink(&folder, Ok(entries));
                stop = flow.is_break();
                flow
            });
            // Taken from the end: this way folders come in the order they were listed, each with all that is in it.
            waiting[first..].reverse();
            match result {
                Err(e) if top || e.is_cancelled() => return Err(e.or_at(&folder)),
                Err(e) => stop = sink(&folder, Err(e.or_at(&folder))).is_break(),
                Ok(()) => {}
            }
            if stop {
                return Ok(());
            }
            top = false;
        }
        Ok(())
    }

    /// One item, as a listing would show it, with the name as it is stored. A link is described as itself, not as what
    /// it leads to.
    fn stat(&self, at: &Location) -> Result<Entry>;

    /// The content of a file, or a part of it. A range that goes past the end is cut there.
    ///
    /// Reading an item with [`Attrs::DEHYDRATED`] downloads it. This method does not check; whoever reads without
    /// being asked to must: [`Attrs::can_read_unasked`].
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>>;

    /// The same, if the file still is the `version` that [`Extra`](crate::entry::Extra) named, and `Changed` if it
    /// isn't. For whoever reads a file in parts: without it, the parts can come from two different files.
    ///
    /// The default asks first and then reads, which leaves a moment in between. S3 does both in one step.
    fn open_version(
        &self,
        at: &Location,
        version: &str,
        range: Option<Range<u64>>,
    ) -> Result<Box<dyn Read + Send>> {
        let now = self.stat(at)?.extra;
        if now.as_ref().and_then(|e| e.version.as_deref()) != Some(version) {
            return Err(Error::new(ErrorKind::Changed).at(at));
        }
        self.open_read(at, range)
    }

    /// Creates or replaces a file. It appears under its name on [`Sink::commit`], complete, or not at all.
    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>>;

    /// Creates one folder. Its parent must exist. `AlreadyExists` if anything has that name.
    fn create_dir(&self, at: &Location) -> Result<()>;

    /// Changes times and attributes of a file or a folder, and nothing else about it. A link is changed itself.
    ///
    /// For what is left to do after copying or unpacking, folders included, whose times change with every file that is
    /// put in; and for "Change it anyway" on a read-only file. `Unsupported` where [`Caps::set_times`] is false.
    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()> {
        let _ = (at, meta);
        Err(Error::unsupported())
    }

    /// Deletes one file, link or empty folder, permanently. A link goes, and what it leads to stays.
    ///
    /// **A read-only item is refused** with `AccessDenied` and [`Reason::ReadOnly`](crate::error::Reason::ReadOnly),
    /// on every system, because the person is asked about those. To delete it anyway, take the attribute away with
    /// [`set_meta`](Self::set_meta) first. The same goes for replacing one, with `rename` or `open_write`.
    fn delete(&self, at: &Location) -> Result<()>;

    /// Deletes items **with everything in them**, permanently, and returns the ones that failed.
    ///
    /// This is the call for "Delete permanently" on whole folders: don't walk through them first. Below a folder it
    /// deletes what it can, and reports what it could not; the folders above such an item stay, and are not reported
    /// as well. It exists because S3 deletes 1,000 objects in one request. `Err` means that it stopped: cancelled, or
    /// refused before anything was deleted.
    ///
    /// `progress` is called from time to time with the number of items that are gone since the last call, and the
    /// latest of them. It may wait, which is how a job is paused, and `Break` stops like `cancel` does.
    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>>;

    /// Renames or moves an item within its volume in one step, whatever its size.
    ///
    /// If something has the target's name already: `AlreadyExists` when `replace` is false. When it is true, a file is
    /// replaced in one step, and a folder never is: that is `AccessDenied`, and merging is up to the caller. A change
    /// in nothing but case is not a conflict. `Unsupported` where there is no such step: the caller then copies and
    /// deletes.
    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()> {
        let _ = (from, to, replace);
        Err(Error::unsupported())
    }

    /// Copies one file without the content passing through Bex, where the storage can do that.
    ///
    /// Asked of the backend of **`from`**, and only when `to` has the same [`Scheme`]. `Unsupported` means that the
    /// caller must read and write. S3 answers that when the connections differ, even if both lead to one server: each
    /// has rights of its own. Disks answer it always, because Windows' own copy is a platform service, `FastOps`.
    ///
    /// `replace` means what it does for [`rename`](Self::rename), with `AlreadyExists` at the latest when the copy is
    /// complete; the old file is there until then. `progress` gets the bytes copied so far. It may wait, which is how
    /// a job is paused, and `Break` stops the copy like `cancel` does. A copy that did not finish leaves nothing
    /// behind.
    fn copy_native(
        &self,
        from: &Location,
        to: &Location,
        replace: bool,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let _ = (from, to, replace, cancel, progress);
        Err(Error::unsupported())
    }
}

/// Where a listing stopped, for [`Backend::list_from`]. Means something only to the backend it came from, and only
/// for the same folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListPlace(Box<str>);

impl ListPlace {
    /// Whatever the backend needs to go on, such as S3's continuation token.
    pub fn new(place: impl Into<Box<str>>) -> Self {
        Self(place.into())
    }

    /// What the backend put in.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What [`Backend::set_meta`] changes. `None` leaves a value as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    /// When the content last changed.
    pub modified: Option<Time>,
    /// When the item was created.
    pub created: Option<Time>,
    /// The attributes a person can set: [`Meta::SETTABLE`]. Other bits are ignored, so the attributes of the original
    /// can be passed on as they are. The bits that are not in it are taken away.
    pub attrs: Option<Attrs>,
}

impl Meta {
    /// The attributes that can be set. The others say how a file is stored, and follow from other calls.
    pub const SETTABLE: Attrs = Attrs::READ_ONLY
        .union(Attrs::HIDDEN)
        .union(Attrs::SYSTEM)
        .union(Attrs::ARCHIVE)
        .union(Attrs::NOT_INDEXED);

    /// Everything a copy should take over from its original.
    pub fn of(entry: &Entry) -> Self {
        let known = |t: Time| t.is_known().then_some(t);
        Self {
            modified: known(entry.modified),
            created: known(entry.created),
            attrs: Some(entry.attrs),
        }
    }
}

/// Where the content of a new file goes. Write it, then [`commit`](Self::commit).
///
/// Dropping a sink without `commit` aborts and leaves nothing behind: a temporary file is removed, a multipart upload
/// is aborted.
pub trait Sink: Write + Send {
    /// Makes the file appear under its name with everything written so far.
    fn commit(self: Box<Self>) -> Result<()>;
}

/// What a location can do. The UI reads these and never asks "is this S3?".
///
/// The default is "nothing", so a new backend has to say yes to each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// Deleting can go to a recycle bin and be undone. Whether a certain file fits in it is a question for the
    /// platform's `RecycleBin`.
    pub recycle_bin: bool,
    /// Changes made by others are reported. Without it, refreshing is up to the person.
    pub watch: bool,
    /// Items have paths that other programs can open. Needed for shell icons, the native menu, Properties, "Open with",
    /// and dragging out without a download.
    pub real_paths: bool,
    /// Renaming is one instant step that either happens or doesn't.
    pub rename: bool,
    /// Times and attributes can be set: [`Backend::set_meta`].
    pub set_times: bool,
    /// `a` and `A` are different files.
    pub case_sensitive: bool,
    /// Links for people without an account can be made.
    pub share_links: bool,
    /// Things can be created, changed and deleted here, as far as is known without trying.
    pub write: bool,
    /// Jumping around is slow, as on a hard disk: work with one worker, in order.
    pub seek_penalty: bool,
    /// Behind a network. Don't prefetch, don't read whole files for a preview.
    pub remote: bool,
    /// A folder can hold more than anyone wants to wait for. The directory model stops after this many items and goes
    /// on when asked: see [`LoadState::Partial`](crate::dir::LoadState::Partial). `None`: a listing is always complete.
    pub list_limit: Option<u32>,
}

/// Identifies a volume. Compare it, don't take it apart.
///
/// Two items with equal keys can be renamed or moved between each other's folders in one step, and jobs on the same
/// volume wait for each other. Different keys don't prove different disks: when in doubt, copying is always right.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VolumeKey(Arc<str>);

impl VolumeKey {
    /// A key. Start it with the kind of storage, so that keys of different backends never meet: `s3:conn/bucket`.
    pub fn new(key: impl Into<Arc<str>>) -> Self {
        Self(key.into())
    }

    /// The key as text, for logs.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What is known about a file before its first byte is written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WriteOpts {
    /// Replace a file that is there. Otherwise an existing one gives `AlreadyExists`, at the latest on commit.
    pub replace: bool,
    /// The final size, if known. Lets S3 choose its part size and a disk check for room.
    pub size_hint: Option<u64>,
    /// The modified time to give the file. Ignored where [`Caps::set_times`] is false. For more, use
    /// [`Backend::set_meta`] after the commit.
    pub modified: Option<Time>,
}

/// Finds the backend for a location. Runs quickly and touches neither disk nor network: work happens when the backend
/// is used. The second argument is the registry itself, for backends that sit on another, such as archives.
pub type Resolver = dyn Fn(&Location, &Backends) -> Result<Arc<dyn Backend>> + Send + Sync;

/// Maps a location to the backend that serves it.
///
/// Built once in `bex-app` and passed to whoever needs it. Clones share the same registrations.
///
/// ```
/// # use std::sync::Arc;
/// # use bex_core::{backend::Backends, location::{Location, Scheme}, testing::MemBackend};
/// let disk = Arc::new(MemBackend::new());
/// let backends = Backends::new();
/// backends.register(Scheme::Local, move |_, _| Ok(disk.clone()));
/// assert!(backends.for_location(&Location::parse(r"C:\x").unwrap()).is_ok());
/// ```
#[derive(Clone, Default)]
pub struct Backends {
    resolvers: Arc<RwLock<HashMap<Scheme, Arc<Resolver>>>>,
}

impl Backends {
    /// An empty registry, in which nothing can be opened.
    pub fn new() -> Self {
        Self::default()
    }

    /// Says how to find the backends of one kind of location. Replaces an earlier registration.
    ///
    /// The resolver is asked every time, so it can answer by drive or by connection, and connections can come and go.
    pub fn register(
        &self,
        scheme: Scheme,
        resolver: impl Fn(&Location, &Backends) -> Result<Arc<dyn Backend>> + Send + Sync + 'static,
    ) {
        self.resolvers.write().insert(scheme, Arc::new(resolver));
    }

    /// The backend for a location. `Unsupported` for pages, which have none, and for kinds nobody registered.
    pub fn for_location(&self, at: &Location) -> Result<Arc<dyn Backend>> {
        let resolver = self.resolvers.read().get(&at.scheme()).cloned();
        resolver
            .ok_or_else(Error::unsupported)
            .and_then(|r| r(at, self))
            .map_err(|e| e.or_at(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{error::ErrorKind, testing::MemBackend};

    #[test]
    fn backends_by_scheme() {
        let backends = Backends::new();
        let at = |t: &str| Location::parse(t).unwrap();
        let error = backends.for_location(&at(r"C:\")).err().unwrap();
        assert_eq!(
            (error.kind(), error.location()),
            (ErrorKind::Unsupported, Some(&at(r"C:\")))
        );

        let disk = Arc::new(MemBackend::new());
        disk.set_caps(Caps {
            rename: true,
            ..Caps::default()
        });
        backends.register(Scheme::Local, move |_, _| Ok(disk.clone()));
        // An archive backend asks for the one that holds the file.
        backends.register(Scheme::Archive, |at, all| match at {
            Location::Archive { file, .. } => all.for_location(file),
            _ => Err(Error::unsupported()),
        });
        assert!(
            backends
                .clone()
                .for_location(&at(r"C:\a.zip\x"))
                .unwrap()
                .caps()
                .rename
        );
        assert!(backends.for_location(&Location::Home).is_err());
    }
}
