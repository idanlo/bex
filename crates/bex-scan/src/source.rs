//! Where listings come from: Windows directly for disks, a [`Backend`] for everything else.

use std::{ops::ControlFlow, sync::Arc, thread};

use bex_core::{
    backend::{Backend, Backends, Caps},
    entry::{Attrs, Entry},
    error::Result,
    job::Cancel,
    location::Location,
};
use bex_platform::LocalBackend;

/// A place to list folders of. Cheap to clone. Every method blocks.
#[derive(Clone)]
pub(crate) struct Source {
    lister: Lister,
    /// Kept, because finding them out means opening the drive.
    caps: Caps,
    /// `\\server`, and not a share of it.
    is_server: bool,
}

#[derive(Clone)]
enum Lister {
    /// Without a vector for each folder.
    Disk(Arc<LocalBackend>),
    Other(Arc<dyn Backend>),
}

impl Source {
    /// The source for a place and what is in it.
    pub fn find(backends: &Backends, at: &Location) -> Result<Self> {
        let backend = backends.for_location(at)?;
        let caps = backend.caps();
        // Paths that other programs can open are paths that Windows can list for us.
        let lister = match at.local() {
            Some(path) if caps.real_paths && !path.is_server() => {
                Lister::Disk(Arc::new(LocalBackend::new(path.root())))
            }
            _ => Lister::Other(backend),
        };
        let is_server = at.local().is_some_and(|path| path.is_server());
        Ok(Self {
            lister,
            caps,
            is_server,
        })
    }

    /// Whether it is a disk of this computer or a server's, which Windows lists.
    pub fn is_disk(&self) -> bool {
        matches!(self.lister, Lister::Disk(_))
    }

    /// How many threads list at once.
    ///
    /// More than 8 made it slower (windows-shell.md, section 15). A hard disk has one head. For servers the number of
    /// our cores says nothing, since the threads wait nearly all the time.
    pub fn threads(&self) -> usize {
        const MOST: usize = 8;
        if self.caps.seek_penalty {
            1
        } else if self.caps.remote {
            MOST
        } else {
            thread::available_parallelism().map_or(4, |cores| cores.get().min(MOST))
        }
    }

    /// Whether every request may cost time or money, so that results should not wait for the next ones.
    pub fn is_slow(&self) -> bool {
        self.caps.remote || !self.is_disk()
    }

    /// Lists a folder. What was found before an error is good.
    ///
    /// To have the bytes on the disk right for every file, Windows must be asked about some of them one by one. That is
    /// for `usage` only.
    pub fn list(
        &self,
        at: &Location,
        usage: bool,
        buffer: &mut Vec<u64>,
        cancel: &Cancel,
        found: &mut dyn FnMut(Entry),
    ) -> Result<()> {
        // The shares of a server have nothing to do with each other, and their files can have the same numbers.
        let one_volume = !self.is_server;
        match &self.lister {
            Lister::Disk(disk) if usage => disk.list_usage(at, buffer, cancel, found),
            Lister::Disk(disk) => disk.list_each(at, buffer, cancel, found),
            Lister::Other(backend) => backend.list(at, cancel, &mut |batch| {
                for entry in batch {
                    let id = entry.id.filter(|_| one_volume);
                    found(Entry { id, ..entry });
                }
                ControlFlow::Continue(())
            }),
        }
    }

    /// Looks at one file itself, and not at what its folder says about it. `None` if it can't be asked, or if that
    /// would take a trip to a server.
    pub fn ask(&self, at: &Location) -> Option<Entry> {
        if self.caps.remote {
            return None;
        }
        let entry = match &self.lister {
            Lister::Disk(disk) => disk.stat_usage(at),
            Lister::Other(backend) => backend.stat(at),
        };
        entry.ok()
    }
}

/// How many bytes a file takes where it is. If that isn't known, as many as it has.
pub(crate) fn on_disk(entry: &Entry) -> u64 {
    entry.allocated.unwrap_or(entry.size)
}

/// Whether to look into a folder. Not into links and junctions, which can lead in circles and to things that are
/// counted elsewhere, and not into folders that are only in the cloud.
pub(crate) fn can_enter(entry: &Entry) -> bool {
    entry.kind.is_container() && !entry.attrs.is_link() && !is_online_folder(entry)
}

/// Whether listing a folder asks a cloud provider for it. That is what the two attributes for it say, and not
/// [`Attrs::DEHYDRATED`], which a folder also gets from an "offline" that anybody can set, for whatever reason.
pub(crate) fn is_online_folder(entry: &Entry) -> bool {
    let fetches = Attrs::RECALL_ON_DATA_ACCESS | Attrs::RECALL_ON_OPEN;
    entry.kind.is_container() && entry.attrs.intersects(fetches)
}
