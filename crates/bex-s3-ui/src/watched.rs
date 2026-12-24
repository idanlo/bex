//! The S3 backend, watched: what listings and downloads run into is what the navigation pane shows about a location.
//!
//! Nothing here asks a server by itself. A location is "offline" because somebody just tried to open it, and stops being
//! that when somebody succeeds.

use std::{
    collections::HashMap,
    io::Read,
    ops::{ControlFlow, Range},
    sync::{Arc, LazyLock},
    time::Instant,
};

use bex_core::{
    backend::{Backend, Backends, Caps, ListPlace, Meta, Sink, VolumeKey, WalkSink, WriteOpts},
    entry::{Entry, Extra, Kind},
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::{ConnId, Location, Scheme},
};
use bex_s3::{Place, Problem, S3, StorageClass};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use parking_lot::Mutex;

/// More pages load by themselves up to here, and then when somebody scrolls near the end (ux-spec.md, section 15).
const LIST_LIMIT: u32 = 10_000;
/// The most that S3 puts in one answer.
const PAGE: usize = 1000;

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
    changed: UnboundedSender<()>,
}

impl Reports {
    pub fn new() -> (Arc<Self>, UnboundedReceiver<()>) {
        let (changed, receiver) = unbounded();
        let reports = Self {
            reach: Mutex::default(),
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

    /// The location was changed or removed. What was known about it isn't true any more.
    pub fn forget(&self, conn: &ConnId) {
        self.reach.lock().remove(conn);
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
            Problem::Settings | Problem::NotS3 | Problem::WrongRegion => true,
            _ => matches!(problem.kind(), ErrorKind::Auth | ErrorKind::Offline),
        }
    }

    /// Adds what the listing knew about how each object is kept.
    fn with_class(&self, at: &Location, mut entries: Vec<Entry>) -> Vec<Entry> {
        for entry in &mut entries {
            if entry.kind != Kind::File || entry.extra.is_some() {
                continue;
            }
            let class = at
                .child(&entry.name, Kind::File)
                .and_then(|at| self.place.storage_class(&at));
            entry.extra = class.and_then(extra);
        }
        entries
    }
}

/// The classes, and the words S3 has for them.
const CLASSES: [(StorageClass, &str); 9] = [
    (StorageClass::Standard, "STANDARD"),
    (StorageClass::ReducedRedundancy, "REDUCED_REDUNDANCY"),
    (StorageClass::InfrequentAccess, "STANDARD_IA"),
    (StorageClass::OneZone, "ONEZONE_IA"),
    (StorageClass::Intelligent, "INTELLIGENT_TIERING"),
    (StorageClass::GlacierInstant, "GLACIER_IR"),
    (StorageClass::Glacier, "GLACIER"),
    (StorageClass::DeepArchive, "DEEP_ARCHIVE"),
    (StorageClass::Express, "EXPRESS_ONEZONE"),
];

/// What people call the storage class in [`Extra::storage_class`]: "Glacier Instant" for `GLACIER_IR`. For the column
/// "Storage class". A word nobody knows here stays as the server wrote it.
pub fn storage_class_name(word: &str) -> &str {
    CLASSES
        .iter()
        .find(|(_, known)| *known == word)
        .map_or(word, |(class, _)| class.label())
}

/// One for each class, because a listing can have a million objects of the same one.
fn extra(class: StorageClass) -> Option<Arc<Extra>> {
    static ALL: LazyLock<Vec<(StorageClass, Arc<Extra>)>> = LazyLock::new(|| {
        CLASSES
            .map(|(class, word)| {
                let extra = Extra {
                    version: None,
                    storage_class: Some(word.into()),
                };
                (class, Arc::new(extra))
            })
            .into()
    });
    ALL.iter()
        .find(|(known, _)| *known == class)
        .map(|(_, extra)| extra.clone())
}

impl Backend for Watched {
    fn caps(&self) -> Caps {
        let caps = self.place.caps();
        Caps {
            list_limit: caps.list_limit.or(Some(LIST_LIMIT)),
            ..caps
        }
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        self.place.volume(at)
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
                sink(self.with_class(at, entries))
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
            if self.place.caps().list_limit.is_some() {
                return self.place.list_from(at, from, cancel, sink);
            }
            let mut next = from.map(|from| from.as_str().to_owned());
            loop {
                cancel.check()?;
                let page = self.place.page(at, "", PAGE, next.as_deref(), cancel)?;
                self.reports.set(&self.conn, Reach::Online);
                let flow = sink(self.with_class(at, page.entries));
                next = page.next;
                if next.is_none() || flow.is_break() {
                    return Ok(next.map(ListPlace::new));
                }
            }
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
        let standard = extra(StorageClass::Standard).expect("known");
        assert_eq!(standard.storage_class.as_deref(), Some("STANDARD"));
        assert!(extra(StorageClass::Other).is_none());
    }
}
