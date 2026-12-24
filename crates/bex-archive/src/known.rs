//! The archives that are being browsed, and what is kept of them: lists of files in memory, unpacked copies on the disk.
//!
//! All of it can be made again, so it goes when nobody has looked at an archive for a while. Who closes the last tab of
//! an archive can say so and doesn't have to wait.

use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use bex_core::{backend::Backends, error::Result, location::Location, path::LocalPath};
use bex_platform::Places;
use parking_lot::Mutex;

use crate::browse::Browsed;

pub(crate) struct Known {
    places: Arc<dyn Places>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// The newest at the end.
    archives: Vec<Arc<Browsed>>,
    /// A thread is waiting for the time to put something away.
    watched: bool,
}

/// How many archives keep their list of files. A list of 100,000 files takes about 15 MB.
const KEPT: usize = 4;
/// How long after its last use.
const REST: Duration = Duration::from_secs(5 * 60);
/// What all unpacked copies together may take of the disk, unless there is only one.
const COPIES: u64 = 2 << 30;

impl Known {
    pub fn new(places: Arc<dyn Places>) -> Self {
        Self {
            places,
            inner: Mutex::default(),
        }
    }

    pub fn places(&self) -> &dyn Places {
        &*self.places
    }

    pub fn find(&self, file: &Location) -> Option<Arc<Browsed>> {
        let inner = self.inner.lock();
        let found = inner.archives.iter().find(|b| b.file().is_same(file));
        found.cloned()
    }

    /// The archive among the ones that are known, or a new one. Touches no disk.
    pub fn browse(self: &Arc<Self>, file: &Location, backends: &Backends) -> Result<Arc<Browsed>> {
        let archive = match self.find(file) {
            Some(archive) => archive,
            // Not under the lock: for an archive in an archive this comes back here.
            None => {
                let backend = backends.for_location(file)?;
                Arc::new(Browsed::new(file.clone(), backend, Arc::downgrade(self)))
            }
        };
        let archives = &mut self.inner.lock().archives;
        let take = |archives: &mut Vec<Arc<Browsed>>, file: &Location| {
            let at = archives.iter().position(|b| b.file().is_same(file))?;
            Some(archives.remove(at))
        };
        // Somebody else may have been here in the meantime. Then theirs counts, it may know more.
        let archive = take(archives, file).unwrap_or(archive);
        if archives.len() >= KEPT {
            archives.remove(0);
        }
        archives.push(archive.clone());
        // The ones that it is inside of go last: it reads through them, so nobody would see what they keep if they were
        // no longer in the list.
        let mut at = file;
        while let Location::Archive { file: outer, .. } = at {
            let outer_one = take(archives, outer);
            archives.extend(outer_one);
            at = outer;
        }
        Ok(archive)
    }

    /// Lets go of everything about an archive, and about the ones inside it.
    pub fn forget(&self, file: &Location) {
        let is_in = |mut at: &Location| loop {
            if at.is_same(file) {
                return true;
            }
            let Location::Archive { file: outer, .. } = at else {
                return false;
            };
            at = outer;
        };
        let gone: Vec<_> = {
            let archives = &mut self.inner.lock().archives;
            archives.extract_if(.., |b| is_in(b.file())).collect()
        };
        // Not under the lock: deleting a large copy takes a moment.
        drop(gone);
    }

    /// How large a copy on the disk for temporary files may get: half of what is free there.
    pub fn room(&self) -> u64 {
        temp_room(&*self.places)
    }

    /// To be called when an archive has been read: puts older copies away if there are too many now, and sees to it
    /// that this one doesn't stay forever.
    pub fn has_new(self: &Arc<Self>) {
        let archives = self.inner.lock().archives.clone();
        let mut copies = 0;
        for (i, archive) in archives.iter().rev().enumerate() {
            copies += archive.copied();
            if copies > COPIES && i > 0 {
                archive.put_away();
            }
        }
        let mut inner = self.inner.lock();
        if inner.watched {
            return;
        }
        let known = Arc::downgrade(self);
        let started = thread::Builder::new()
            .name("bex-archive-rest".into())
            // It sleeps until something can be put away, which is at most once per rest, and ends when nothing is left.
            .spawn(move || {
                while let Some(wait) = known.upgrade().and_then(|k| k.rest(Instant::now())) {
                    thread::sleep(wait);
                }
            });
        match started {
            Ok(_) => inner.watched = true,
            Err(e) => log::warn!("the copies of archives stay until Bex ends: {e}"),
        }
    }

    /// Puts away what has not been used for a while. Returns how long nothing else can happen. `None` if nothing is kept
    /// any more, and then somebody has to start the thread again.
    pub(crate) fn rest(&self, now: Instant) -> Option<Duration> {
        let mut inner = self.inner.lock();
        let mut next: Option<Duration> = None;
        for archive in &inner.archives {
            let left = match archive.unused_since() {
                None => continue,
                Some(used) => REST.saturating_sub(now.saturating_duration_since(used)),
            };
            if left.is_zero() {
                archive.put_away();
            } else {
                next = Some(next.map_or(left, |next| next.min(left)));
            }
        }
        inner.watched = next.is_some();
        next
    }
}

/// How much Bex takes of the disk with the temporary files for one archive.
pub(crate) fn temp_room(places: &dyn Places) -> u64 {
    let temp = LocalPath::from_path(&std::env::temp_dir());
    let volume = temp.and_then(|temp| places.volume_info(&temp).ok());
    volume.map_or(u64::MAX, |volume| volume.free / 2)
}
