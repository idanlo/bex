//! The interface every kind of storage implements.

use std::{
    collections::HashMap,
    io::{Read, Write},
    ops::{ControlFlow, Range},
    sync::Arc,
};

use parking_lot::RwLock;

use crate::{
    entry::{Entry, Time},
    error::{Error, Result},
    job::Cancel,
    location::{Location, Scheme},
};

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

    /// One item, as a listing would show it. A link is described as itself, not as what it leads to.
    fn stat(&self, at: &Location) -> Result<Entry>;

    /// The content of a file, or a part of it. A range that goes past the end is cut there.
    ///
    /// Reading an item with [`Attrs::DEHYDRATED`](crate::entry::Attrs::DEHYDRATED) downloads it. This method does not
    /// check; whoever reads without being asked to must.
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>>;

    /// Creates or replaces a file. It appears under its name on [`Sink::commit`], complete, or not at all.
    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>>;

    /// Creates one folder. Its parent must exist. `AlreadyExists` if anything has that name.
    fn create_dir(&self, at: &Location) -> Result<()>;

    /// Deletes one file, link or empty folder, permanently.
    fn delete(&self, at: &Location) -> Result<()>;

    /// Deletes items with everything in them, permanently, and returns the ones that failed.
    ///
    /// Exists because S3 deletes 1,000 objects in one request. `Err` means that it stopped: cancelled, or refused
    /// before anything was deleted.
    fn delete_many(&self, items: &[Location], cancel: &Cancel) -> Result<Vec<(Location, Error)>>;

    /// Renames or moves an item within its volume in one step, whatever its size.
    ///
    /// `AlreadyExists` if the target exists and `replace` is false. `Unsupported` where there is no such step: the
    /// caller then copies and deletes.
    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()> {
        let _ = (from, to, replace);
        Err(Error::unsupported())
    }

    /// Copies one file without the content passing through Bex, where the storage can do that.
    ///
    /// `progress` gets the bytes copied so far, and `Break` stops the copy like `cancel` does. A copy that did not
    /// finish leaves nothing behind. `Unsupported` means the caller must read and write.
    fn copy_native(
        &self,
        from: &Location,
        to: &Location,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let _ = (from, to, cancel, progress);
        Err(Error::unsupported())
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
    /// A file's modified time can be set.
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
    /// The modified time to give the file. Ignored where [`Caps::set_times`] is false.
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
