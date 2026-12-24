//! The S3 backend, watched: what listings and downloads run into is what the navigation pane shows about a location.
//!
//! Nothing here asks a server by itself. A location is "offline" because somebody just tried to open it, and stops being
//! that when somebody succeeds.

use std::{
    collections::{HashMap, HashSet},
    io::Read,
    ops::{ControlFlow, Range},
    sync::Arc,
    time::Instant,
};

use bex_core::{
    backend::{Backend, Backends, Caps, ListPlace, Meta, Sink, VolumeKey, WalkSink, WriteOpts},
    entry::Entry,
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::{ConnId, Location, Scheme},
};
use bex_s3::{Place, Problem, S3, StorageClass};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use parking_lot::Mutex;

/// How it went the last time somebody used a saved location.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Reach {
    /// Nobody has, since Bex started.
    #[default]
    Unknown,
    /// It is being tried for the first time, or for the first time after something went wrong.
    Connecting(Instant),
    /// It worked.
    Online,
    /// The server can't be reached, or doesn't let this location in.
    Trouble(Problem),
}

/// What is known about all of them. Written by the threads that use a backend, read by the UI.
pub(crate) struct Reports {
    reach: Mutex<HashMap<ConnId, Reach>>,
    busy: Mutex<HashSet<ConnId>>,
    changed: UnboundedSender<()>,
}

impl Reports {
    pub fn new() -> (Arc<Self>, UnboundedReceiver<()>) {
        let (changed, receiver) = unbounded();
        let reports = Self {
            reach: Mutex::default(),
            busy: Mutex::default(),
            changed,
        };
        (Arc::new(reports), receiver)
    }

    pub fn get(&self, conn: &ConnId) -> Reach {
        self.reach.lock().get(conn).copied().unwrap_or_default()
    }

    pub fn set(&self, conn: &ConnId, reach: Reach) {
        let old = self.reach.lock().insert(conn.clone(), reach);
        if old != Some(reach) {
            // The receiver is gone only when Bex ends.
            _ = self.changed.unbounded_send(());
        }
    }

    pub fn is_busy(&self, conn: &ConnId) -> bool {
        self.busy.lock().contains(conn)
    }

    pub fn set_busy(&self, conn: &ConnId, busy: bool) {
        let changed = {
            let mut all = self.busy.lock();
            match busy {
                true => all.insert(conn.clone()),
                false => all.remove(conn),
            }
        };
        if changed {
            _ = self.changed.unbounded_send(());
        }
    }

    /// Something else about a location is different now.
    pub fn tell(&self) {
        _ = self.changed.unbounded_send(());
    }

    /// The location was changed or removed. What was known about it isn't true any more.
    pub fn forget(&self, conn: &ConnId) {
        self.reach.lock().remove(conn);
        self.busy.lock().remove(conn);
        _ = self.changed.unbounded_send(());
    }
}

/// Makes `s3://` locations work everywhere, and has every use of them reported.
pub(crate) fn register(s3: &S3, reports: &Arc<Reports>, backends: &Backends) {
    let (s3, reports) = (s3.clone(), reports.clone());
    backends.register(Scheme::S3, move |at, _| {
        let place = s3.place(at)?;
        // Without an endpoint the engine would go to Amazon's servers. Nobody can add such a location here, but it can
        // be written into the settings file by hand, and Bex goes nowhere that isn't written down.
        if place.connection().endpoint.is_none() {
            return Err(Error::other("Settings: the location has no endpoint").at(at));
        }
        Ok(Arc::new(Watched {
            conn: place.connection().conn_id(),
            start: place.connection().location(),
            place,
            reports: reports.clone(),
        }))
    });
}

struct Watched {
    place: Place,
    conn: ConnId,
    /// Where the location starts. Not being allowed in there is a problem of the location; further inside it isn't.
    start: Location,
    reports: Arc<Reports>,
}

impl Watched {
    fn watch<T>(&self, at: &Location, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let before = self.reports.get(&self.conn);
        if before != Reach::Online {
            let since = match before {
                Reach::Connecting(since) => since,
                _ => Instant::now(),
            };
            self.reports.set(&self.conn, Reach::Connecting(since));
        }
        let result = work();
        let now = match &result {
            Ok(_) => Reach::Online,
            // Somebody went elsewhere before it was clear.
            Err(e) if e.is_cancelled() => match before {
                Reach::Connecting(_) => Reach::Unknown,
                before => before,
            },
            Err(e) => match Problem::of(e) {
                Some(problem) if self.concerns_all(at, problem) => Reach::Trouble(problem),
                // It answered, and what it said was about this one item.
                _ => Reach::Online,
            },
        };
        self.reports.set(&self.conn, now);
        result
    }

    fn concerns_all(&self, at: &Location, problem: Problem) -> bool {
        match problem {
            Problem::NoAccess | Problem::NoSuchBucket => at.is_same(&self.start),
            Problem::Busy | Problem::ServerError => false,
            Problem::Settings
            | Problem::NoCertificateFile
            | Problem::NotACertificate
            | Problem::NotS3
            | Problem::WrongRegion => true,
            _ => matches!(problem.kind(), ErrorKind::Auth | ErrorKind::Offline),
        }
    }
}

/// What people call a [storage class](bex_core::entry::Extra::storage_class): "Glacier Instant" for `GLACIER_IR`. For the
/// column "Storage class". A word nobody knows here stays as the server wrote it.
pub fn storage_class_name(word: &str) -> &str {
    match StorageClass::from_s3(word) {
        StorageClass::Other => word,
        class => class.label(),
    }
}

impl Backend for Watched {
    fn caps(&self) -> Caps {
        self.place.caps()
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        self.place.volume(at)
    }

    fn is_out_of_reach(&self) -> bool {
        self.place.is_out_of_reach()
    }

    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.watch(at, || {
            self.place.list(at, cancel, &mut |entries| {
                self.reports.set(&self.conn, Reach::Online);
                sink(entries)
            })
        })
    }

    fn list_from(
        &self,
        at: &Location,
        from: Option<&ListPlace>,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<Option<ListPlace>> {
        self.watch(at, || {
            self.place.list_from(at, from, cancel, &mut |entries| {
                self.reports.set(&self.conn, Reach::Online);
                sink(entries)
            })
        })
    }

    fn walk(&self, at: &Location, cancel: &Cancel, sink: &mut WalkSink<'_>) -> Result<()> {
        self.watch(at, || Backend::walk(&self.place, at, cancel, sink))
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        self.watch(at, || self.place.stat(at))
    }

    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        self.watch(at, || self.place.open_read(at, range))
    }

    fn open_version(
        &self,
        at: &Location,
        version: &str,
        range: Option<Range<u64>>,
    ) -> Result<Box<dyn Read + Send>> {
        self.watch(at, || self.place.open_version(at, version, range))
    }

    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.watch(at, || self.place.open_write(at, opt))
    }

    fn create_dir(&self, at: &Location) -> Result<()> {
        self.watch(at, || self.place.create_dir(at))
    }

    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()> {
        self.place.set_meta(at, meta)
    }

    fn delete(&self, at: &Location) -> Result<()> {
        self.watch(at, || self.place.delete(at))
    }

    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        self.place.delete_many(items, cancel, progress)
    }

    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()> {
        self.place.rename(from, to, replace)
    }

    fn copy_native(
        &self,
        from: &Location,
        to: &Location,
        replace: bool,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        self.place.copy_native(from, to, replace, cancel, progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_classes_have_names() {
        assert_eq!(storage_class_name("GLACIER_IR"), "Glacier Instant");
        assert_eq!(storage_class_name("SNOW"), "SNOW");
        assert_eq!(storage_class_name("STANDARD"), "Standard");
    }
}
