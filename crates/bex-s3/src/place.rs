//! The [`Backend`] for S3 locations, and what S3 has beyond it.

use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    io::Read,
    ops::{ControlFlow, Range},
    sync::Arc,
    time::Duration,
};

use bex_core::{
    backend::{Backend, Caps, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, Kind, Time},
    error::{Error, Result},
    job::Cancel,
    location::{ConnId, Location},
};
use bex_settings::{Connection, SignIn};
use parking_lot::Mutex;

use crate::{
    client::{Call, Client, Head, Making},
    copy, delete,
    download::Download,
    problem::{Fault, Problem},
    time,
    upload::{Leftover, Upload, abandon},
    wire::Stop,
    xml::{Object, Page},
};

/// Storage classes that are remembered from listings, at most. Beyond that the memory starts anew.
const MOST_CLASSES: usize = 200_000;

/// How an object is kept, which decides what reading it costs and how long that takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StorageClass {
    /// Also when the server doesn't say.
    #[default]
    Standard,
    /// `REDUCED_REDUNDANCY`.
    ReducedRedundancy,
    /// `STANDARD_IA`.
    InfrequentAccess,
    /// `ONEZONE_IA`.
    OneZone,
    /// `INTELLIGENT_TIERING`.
    Intelligent,
    /// `GLACIER_IR`. Can be read at once, unlike the other two.
    GlacierInstant,
    /// `GLACIER`. Has to be restored first.
    Glacier,
    /// `DEEP_ARCHIVE`. Has to be restored first.
    DeepArchive,
    /// `EXPRESS_ONEZONE`.
    Express,
    /// One of another server's own.
    Other,
}

impl StorageClass {
    fn from_s3(word: &str) -> Self {
        match word {
            "" | "STANDARD" => Self::Standard,
            "REDUCED_REDUNDANCY" => Self::ReducedRedundancy,
            "STANDARD_IA" => Self::InfrequentAccess,
            "ONEZONE_IA" => Self::OneZone,
            "INTELLIGENT_TIERING" => Self::Intelligent,
            "GLACIER_IR" => Self::GlacierInstant,
            "GLACIER" => Self::Glacier,
            "DEEP_ARCHIVE" => Self::DeepArchive,
            "EXPRESS_ONEZONE" => Self::Express,
            _ => Self::Other,
        }
    }

    /// For the column "Storage class".
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::ReducedRedundancy => "Reduced Redundancy",
            Self::InfrequentAccess => "Standard-IA",
            Self::OneZone => "One Zone-IA",
            Self::Intelligent => "Intelligent-Tiering",
            Self::GlacierInstant => "Glacier Instant",
            Self::Glacier => "Glacier Flexible",
            Self::DeepArchive => "Glacier Deep Archive",
            Self::Express => "Express One Zone",
            Self::Other => "Other",
        }
    }

    /// Whether it takes hours until such an object can be read.
    pub fn is_archived(self) -> bool {
        matches!(self, Self::Glacier | Self::DeepArchive)
    }
}

/// A part of a listing, in the order of the names. See [`Place::page`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    /// Folders first, then objects.
    pub entries: Vec<Entry>,
    /// Gets the next page. `None` at the end.
    pub next: Option<String>,
}

/// What is below a folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Objects, without those that only stand for a folder.
    pub objects: u64,
    /// Their size together.
    pub bytes: u64,
}

/// What S3 knows about one object.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    /// As in a listing.
    pub entry: Entry,
    /// See [`StorageClass`].
    pub storage_class: StorageClass,
    /// `text/html`.
    pub content_type: String,
    /// Without its quotes. Often the MD5 of the content, but not for objects that were uploaded in parts.
    pub etag: String,
    /// What people attached, without `x-amz-meta-`.
    pub metadata: Vec<(String, String)>,
    /// How many tags it has.
    pub tags: u64,
    /// For archived objects.
    pub restore: Restore,
}

/// Whether an archived object can be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Restore {
    /// Nobody asked for it, or it isn't archived.
    #[default]
    None,
    /// Asked for, takes hours.
    Running,
    /// It can be read until then.
    Until(Time),
}

/// A link that works for everybody.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareLink {
    /// Whoever has it can read the object. Don't log it.
    pub url: String,
    /// When it stops working. Can be earlier than asked for: with temporary keys, links end when the keys do.
    pub expires: Time,
}

/// What the keys may do in a bucket. `None` where it can't be found out without a risk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Access {
    /// Open and download objects. Listing worked, or there would be no answer.
    pub read: Option<bool>,
    /// Upload, make folders, copy to here.
    pub write: Option<bool>,
    /// Delete.
    pub delete: Option<bool>,
}

/// An upload in parts that nobody finished, by whatever program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenUpload {
    /// The object it would have become.
    pub key: String,
    /// The server's name for it.
    pub id: String,
    /// When it began. It can still be running.
    pub started: Time,
}

/// What all places of a connection share.
pub(crate) struct Shared {
    pub client: Arc<Client>,
    conn: ConnId,
    /// By the hash of bucket and key: a listing has no field for it, and there can be many. Only those that are not
    /// [`StorageClass::Standard`].
    classes: Mutex<HashMap<u64, StorageClass>>,
    hasher: RandomState,
    /// By bucket. Only what was found out: see [`Place::check_access`].
    writable: Mutex<HashMap<String, bool>>,
}

impl Shared {
    pub fn new(client: Client) -> Self {
        Self {
            conn: client.connection().conn_id(),
            client: Arc::new(client),
            classes: Mutex::default(),
            hasher: RandomState::new(),
            writable: Mutex::default(),
        }
    }

    fn remember(&self, bucket: &str, objects: &[Object]) {
        let mut classes = self.classes.lock();
        for object in objects {
            let id = self.hasher.hash_one((bucket, object.key.as_str()));
            match StorageClass::from_s3(&object.storage_class) {
                StorageClass::Standard => _ = classes.remove(&id),
                class => {
                    if classes.len() >= MOST_CLASSES {
                        classes.clear();
                    }
                    classes.insert(id, class);
                }
            }
        }
    }
}

/// A bucket of a saved connection, or its list of buckets. Get one from [`S3::place`](crate::S3::place), or as the
/// [`Backend`] of a location.
///
/// Every method blocks until the server has answered. They all end with `Cancelled` shortly after `cancel`, or the flag
/// of [`Cancel::watch`], is set, also when the server is silent.
///
/// Every error carries a [`Problem`] and the location. A lost connection, a busy server and one in the wrong region
/// were dealt with before an error comes out.
#[derive(Clone)]
pub struct Place {
    shared: Arc<Shared>,
    bucket: Arc<str>,
}

/// The key of a folder, which ends in `/` unless it is the bucket.
fn folder_key(key: &str) -> String {
    let slash = if key.is_empty() || key.ends_with('/') {
        ""
    } else {
        "/"
    };
    format!("{key}{slash}")
}

fn object_entry(name: &str, object: &Object) -> Entry {
    let archived = StorageClass::from_s3(&object.storage_class).is_archived();
    Entry {
        modified: time::parse(&object.modified),
        attrs: if archived {
            Attrs::OFFLINE | Attrs::DEHYDRATED
        } else {
            Attrs::default()
        },
        ..Entry::file(name, object.size)
    }
}

fn last_part(key: &str) -> &str {
    let key = key.strip_suffix('/').unwrap_or(key);
    key.rsplit('/').next().unwrap_or(key)
}

impl Place {
    pub(crate) fn new(shared: Arc<Shared>, bucket: Arc<str>) -> Self {
        Self { shared, bucket }
    }

    pub(crate) fn client(&self) -> &Arc<Client> {
        &self.shared.client
    }

    /// The settings it was opened with.
    pub fn connection(&self) -> &Connection {
        self.client().connection()
    }

    /// How long S3 has been asking us to slow down. "S3 is busy. Still trying…" is for more than 30 seconds.
    pub fn busy_for(&self) -> Option<Duration> {
        self.client().busy_for()
    }

    /// Bucket and key. Locations of a bucket that no connection was chosen for are taken as ours.
    fn parts<'a>(&self, at: &'a Location) -> Result<(&'a Arc<str>, &'a str)> {
        match at {
            Location::S3 { conn, bucket, key }
                if *conn == self.shared.conn || conn.is_unresolved() =>
            {
                Ok((bucket, key))
            }
            _ => Err(Error::unsupported().at(at)),
        }
    }

    /// The same for what needs an object or a folder inside a bucket.
    fn inside<'a>(&self, at: &'a Location) -> Result<(&'a Arc<str>, &'a str)> {
        match self.parts(at)? {
            (bucket, key) if !bucket.is_empty() && !key.is_empty() => Ok((bucket, key)),
            _ => Err(Error::unsupported().at(at)),
        }
    }

    fn object<'a>(&self, at: &'a Location) -> Result<(&'a Arc<str>, &'a str)> {
        match self.inside(at)? {
            (_, key) if key.ends_with('/') => {
                Err(Error::from(Fault::new(Problem::Unsupported, "it is a folder")).at(at))
            }
            found => Ok(found),
        }
    }

    fn page_of(
        &self,
        call: &Call,
        bucket: &str,
        folder: &str,
        starts_with: &str,
        most: usize,
        after: Option<&str>,
    ) -> Result<Listed, Fault> {
        let prefix = format!("{folder}{starts_with}");
        let page = self
            .client()
            .list(call, bucket, &prefix, true, most, after)?;
        self.shared.remember(bucket, &page.objects);
        let Page {
            objects,
            prefixes,
            next,
        } = page;
        let mut entries = Vec::with_capacity(objects.len() + prefixes.len());
        for prefix in &prefixes {
            match prefix
                .get(folder.len()..)
                .map(|rest| rest.trim_end_matches('/'))
            {
                Some(name) if !name.is_empty() => entries.push(Entry::folder(name)),
                // Keys with two slashes in a row. A folder without a name can't be shown or opened.
                _ => log::warn!("the folder {prefix} has no name and is left out"),
            }
        }
        for object in &objects {
            match object.key.get(folder.len()..) {
                Some("") | None => {} // stands for the folder itself
                Some(name) => entries.push(object_entry(name, object)),
            }
        }
        Ok(Listed { entries, next })
    }

    /// Up to `most` items of a folder, 1,000 at best, whose names start with `starts_with`. For a view that loads more
    /// when somebody scrolls: [`list`](Backend::list) gets everything.
    pub fn page(
        &self,
        at: &Location,
        starts_with: &str,
        most: usize,
        after: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Listed> {
        let (bucket, key) = self.parts(at)?;
        let call = Call::browse(&Stop::here().and(cancel));
        if bucket.is_empty() {
            let mut entries = self.buckets(&call).map_err(|e| Error::from(e).at(at))?;
            entries.retain(|e| e.name.display().starts_with(starts_with));
            return Ok(Listed {
                entries,
                next: None,
            });
        }
        self.page_of(&call, bucket, &folder_key(key), starts_with, most, after)
            .map_err(|e| Error::from(e).at(at))
    }

    fn buckets(&self, call: &Call) -> Result<Vec<Entry>, Fault> {
        let buckets = self.client().list_buckets(call)?;
        let entry = |(name, created): (String, String)| Entry {
            created: time::parse(&created),
            ..Entry::new(name.as_str(), Kind::Bucket)
        };
        Ok(buckets.into_iter().map(entry).collect())
    }

    /// Everything below a folder, whatever the depth, in the order of the keys and with one request for 1,000 objects.
    /// Gives each item's path from the folder, `a/b.txt`, and its entry. Folders come only if an object stands for
    /// them; their paths end in `/`.
    pub fn walk(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<(String, Entry)>) -> ControlFlow<()>,
    ) -> Result<()> {
        let (bucket, key) = self.parts(at)?;
        if bucket.is_empty() {
            return Err(Error::unsupported().at(at));
        }
        let folder = folder_key(key);
        let call = Call::browse(&Stop::here().and(cancel));
        let mut after = None;
        loop {
            let page = self
                .client()
                .list(&call, bucket, &folder, false, 1000, after.as_deref())
                .map_err(|e| Error::from(e).at(at))?;
            self.shared.remember(bucket, &page.objects);
            let items = page.objects.iter().filter_map(|object| {
                let path = object.key.get(folder.len()..).filter(|p| !p.is_empty())?;
                let entry = if path.ends_with('/') {
                    Entry {
                        modified: time::parse(&object.modified),
                        ..Entry::folder(last_part(path))
                    }
                } else {
                    object_entry(last_part(path), object)
                };
                Some((path.to_owned(), entry))
            });
            after = page.next.clone();
            if sink(items.collect()).is_break() || after.is_none() {
                return Ok(());
            }
        }
    }

    /// Counts what is below a folder. Takes a request for 1,000 objects, so only on demand. `progress` gets what was
    /// counted so far.
    pub fn totals(
        &self,
        at: &Location,
        cancel: &Cancel,
        progress: &mut dyn FnMut(Totals),
    ) -> Result<Totals> {
        let mut totals = Totals::default();
        self.walk(at, cancel, &mut |items| {
            for (_, entry) in items.iter().filter(|(_, entry)| entry.kind == Kind::File) {
                totals.objects += 1;
                totals.bytes += entry.size;
            }
            progress(totals);
            ControlFlow::Continue(())
        })?;
        Ok(totals)
    }

    /// The storage class of an object that was listed or looked at. `None` for a folder, and for one that nobody
    /// listed the class is said to be [`StorageClass::Standard`]. Quick: asks nobody.
    pub fn storage_class(&self, at: &Location) -> Option<StorageClass> {
        let (bucket, key) = self.object(at).ok()?;
        let id = self.shared.hasher.hash_one((&**bucket, key));
        Some(
            self.shared
                .classes
                .lock()
                .get(&id)
                .copied()
                .unwrap_or_default(),
        )
    }

    /// `HEAD` has no body, so a refused one doesn't say why. A listing does, and it needs the same keys.
    fn head(&self, call: &Call, bucket: &str, key: &str) -> Result<Head, Fault> {
        let fault = match self.client().head(call, bucket, key) {
            Ok(head) => return Ok(head),
            Err(fault) => fault,
        };
        if !matches!(fault.status, 400 | 401 | 403) || !fault.code.is_empty() {
            return Err(fault);
        }
        let page = self.client().list(call, bucket, key, false, 1, None)?;
        match page.objects.into_iter().next() {
            Some(object) if object.key == key => Ok(Head {
                size: object.size,
                modified: object.modified,
                storage_class: object.storage_class,
                ..Head::default()
            }),
            _ => Err(Fault {
                problem: Problem::NotFound,
                ..fault
            }),
        }
    }

    /// The entry of a folder, if anything is in it or stands for it.
    fn folder(&self, call: &Call, bucket: &str, key: &str) -> Result<Option<Entry>, Fault> {
        let folder = folder_key(key);
        let page = self.client().list(call, bucket, &folder, false, 1, None)?;
        Ok(page.objects.first().map(|first| {
            let marker = first.key == folder;
            Entry {
                modified: if marker {
                    time::parse(&first.modified)
                } else {
                    Time::UNKNOWN
                },
                ..Entry::folder(last_part(&folder))
            }
        }))
    }

    fn look(&self, call: &Call, bucket: &str, key: &str) -> Result<Entry, Fault> {
        if bucket.is_empty() {
            return Ok(Entry::folder(self.connection().name.as_str()));
        }
        if key.is_empty() {
            return match self.client().head_bucket(call, bucket) {
                Ok(()) => Ok(Entry::new(bucket, Kind::Bucket)),
                Err(fault) if fault.problem == Problem::NotFound => Err(Fault {
                    problem: Problem::NoSuchBucket,
                    ..fault
                }),
                // For the reason, as above. Some may list a bucket and not look at it.
                Err(fault) if matches!(fault.status, 400 | 401 | 403) => {
                    self.client().list(call, bucket, "", true, 1, None)?;
                    Ok(Entry::new(bucket, Kind::Bucket))
                }
                Err(fault) => Err(fault),
            };
        }
        let missing = || Fault::new(Problem::NotFound, "");
        if key.ends_with('/') {
            return self.folder(call, bucket, key)?.ok_or_else(missing);
        }
        match self.head(call, bucket, key) {
            Ok(head) => {
                let object = Object {
                    key: key.into(),
                    size: head.size,
                    modified: head.modified,
                    storage_class: head.storage_class,
                };
                self.shared.remember(bucket, std::slice::from_ref(&object));
                Ok(object_entry(last_part(key), &object))
            }
            // Typed without the slash.
            Err(fault) if fault.problem == Problem::NotFound => {
                self.folder(call, bucket, key)?.ok_or(fault)
            }
            Err(fault) => Err(fault),
        }
    }

    /// Everything S3 says about an object, for Properties and the details pane.
    pub fn details(&self, at: &Location, cancel: &Cancel) -> Result<Details> {
        let (bucket, key) = self.object(at)?;
        let call = Call::browse(&Stop::here().and(cancel));
        let head = self
            .head(&call, bucket, key)
            .map_err(|e| Error::from(e).at(at))?;
        let mut content_type = String::new();
        let mut metadata = Vec::new();
        for (name, value) in head.metadata {
            if let Some(name) = name.strip_prefix("x-amz-meta-") {
                metadata.push((name.to_owned(), value));
            } else if name == "content-type" {
                content_type = value;
            }
        }
        // ongoing-request="false", expiry-date="Fri, 25 Dec 2026 00:00:00 GMT"
        let restore = if head.restore.contains("ongoing-request=\"true\"") {
            Restore::Running
        } else {
            let date = head.restore.split("expiry-date=\"").nth(1);
            date.and_then(|rest| rest.split('"').next())
                .map_or(Restore::None, |date| Restore::Until(time::parse(date)))
        };
        let object = Object {
            key: key.into(),
            size: head.size,
            modified: head.modified,
            storage_class: head.storage_class,
        };
        self.shared.remember(bucket, std::slice::from_ref(&object));
        let mut entry = object_entry(last_part(key), &object);
        if matches!(restore, Restore::Until(_)) {
            entry.attrs = Attrs::default();
        }
        Ok(Details {
            entry,
            storage_class: StorageClass::from_s3(&object.storage_class),
            content_type,
            etag: head.etag.trim_matches('"').to_owned(),
            metadata,
            tags: head.tags,
            restore,
        })
    }

    /// Asks for an archived object to be readable for some days. That takes hours: [`details`](Self::details) says when
    /// it is done.
    pub fn restore(&self, at: &Location, days: u32, cancel: &Cancel) -> Result<()> {
        let (bucket, key) = self.object(at)?;
        let call = Call::browse(&Stop::here().and(cancel));
        self.client()
            .restore(&call, bucket, key, days.max(1))
            .map_err(|e| Error::from(e).at(at))
    }

    /// A link to an object that works without signing in, for up to 7 days. The first one for a bucket asks the server
    /// where the bucket is; the others are made here.
    pub fn share_link(&self, at: &Location, time: Duration, cancel: &Cancel) -> Result<ShareLink> {
        let (bucket, key) = self.object(at)?;
        let call = Call::browse(&Stop::here().and(cancel));
        let link = self.client().link(&call, bucket, key, time);
        let (url, end) = link.map_err(|e| Error::from(e).at(at))?;
        Ok(ShareLink {
            url,
            expires: Time::from_unix(end, 0),
        })
    }

    /// Whether deleted and replaced objects stay in the bucket as earlier versions. `None` if the keys may not know.
    pub fn keeps_versions(&self, at: &Location, cancel: &Cancel) -> Result<Option<bool>> {
        let (bucket, _) = self.parts(at)?;
        let call = Call::browse(&Stop::here().and(cancel));
        self.client()
            .is_versioned(&call, bucket)
            .map_err(|e| Error::from(e).at(at))
    }

    /// Finds out what the keys may do at a place, without changing anything there. [`caps`](Backend::caps) knows about
    /// it from then on.
    ///
    /// Writing: an upload in parts is begun and aborted, which nobody sees. Deleting: a name is deleted that doesn't
    /// exist. That is left out where it could leave a mark in the history of the bucket.
    pub fn check_access(&self, at: &Location, cancel: &Cancel) -> Result<Access> {
        let (bucket, key) = self.parts(at)?;
        if bucket.is_empty() {
            return Err(Error::unsupported().at(at));
        }
        self.access(&Stop::here().and(cancel), bucket, &folder_key(key))
            .map_err(|e| Error::from(e).at(at))
    }

    pub(crate) fn access(&self, stop: &Stop, bucket: &str, folder: &str) -> Result<Access, Fault> {
        let call = Call::browse(stop);
        let client = self.client();
        client.list(&call, bucket, folder, true, 1, None)?;
        let chance = RandomState::new().hash_one("bex");
        let key = format!("{folder}.bex-test-{chance:016x}");
        let answer = |result: Result<(), Fault>, fine: Problem| match result {
            Ok(()) => Ok(Some(true)),
            Err(fault) if fault.problem == fine => Ok(Some(true)),
            Err(fault) if fault.problem == Problem::NoAccess => Ok(Some(false)),
            Err(fault) if fault.is_cancelled() || fault.status == 0 => Err(fault),
            Err(fault) => {
                log::debug!("the test doesn't say anything: {fault:?}");
                Ok(None)
            }
        };
        let read = answer(
            client.head(&call, bucket, &key).map(drop),
            Problem::NotFound,
        )?;
        stop.check()?;
        let upload = client.create_upload(bucket, &key, &Making::default());
        let write = answer(
            upload.map(|id| {
                abandon(Leftover {
                    client: client.clone(),
                    bucket: bucket.into(),
                    key: key.clone(),
                    id,
                });
            }),
            Problem::NotFound,
        )?;
        let can_leave_mark = match client.is_versioned(&call, bucket)? {
            Some(versioned) => versioned,
            None => !client.checks_conditions(),
        };
        let delete = if can_leave_mark {
            None
        } else {
            let result = client.try_delete(&call, bucket, &key);
            match result {
                Err(fault) if fault.problem == Problem::Changed => Some(true),
                result => answer(result, Problem::NotFound)?,
            }
        };
        if let Some(write) = write {
            let mut writable = self.shared.writable.lock();
            writable.insert(bucket.to_owned(), write || delete == Some(true));
        }
        Ok(Access {
            read,
            write,
            delete,
        })
    }

    /// Uploads in parts that were begun and never finished, below a folder. They cost money, and no listing shows them.
    /// Those of Bex are aborted when something goes wrong, so these are from other programs, from a Bex that was killed,
    /// or still running.
    pub fn open_uploads(&self, at: &Location, cancel: &Cancel) -> Result<Vec<OpenUpload>> {
        let (bucket, key) = self.parts(at)?;
        if bucket.is_empty() {
            return Err(Error::unsupported().at(at));
        }
        let call = Call::browse(&Stop::here().and(cancel));
        let found = self
            .client()
            .list_uploads(&call, bucket, key)
            .map_err(|e| Error::from(e).at(at))?;
        Ok(found
            .into_iter()
            .map(|upload| OpenUpload {
                started: time::parse(&upload.started),
                key: upload.key,
                id: upload.id,
            })
            .collect())
    }

    /// Throws away the parts of an unfinished upload. Breaks it if it is still running somewhere.
    pub fn abort_upload(&self, at: &Location, upload: &OpenUpload) -> Result<()> {
        let (bucket, _) = self.parts(at)?;
        self.client()
            .abort_upload(&Call::settle(), (bucket, &upload.key, &upload.id))
            .map_err(|e| Error::from(e).at(at))
    }

    /// Makes a bucket. For tests and the command line: Bex has no command for it.
    pub fn create_bucket(&self, bucket: &str) -> Result<()> {
        self.client().create_bucket(bucket).map_err(Error::from)
    }

    /// Removes an empty bucket. See [`create_bucket`](Self::create_bucket).
    pub fn delete_bucket(&self, bucket: &str) -> Result<()> {
        self.client().delete_bucket(bucket).map_err(Error::from)
    }
}

impl Backend for Place {
    /// `write` is what is known: true with keys until [`check_access`](Place::check_access) finds otherwise, false
    /// without a sign-in.
    fn caps(&self) -> Caps {
        let signed = self.connection().sign_in != SignIn::None;
        let known = self.shared.writable.lock().get(&*self.bucket).copied();
        Caps {
            case_sensitive: true,
            remote: true,
            share_links: signed && !self.bucket.is_empty(),
            write: !self.bucket.is_empty() && known.unwrap_or(signed),
            ..Caps::default()
        }
    }

    fn volume(&self, at: &Location) -> VolumeKey {
        let bucket = match at {
            Location::S3 { bucket, .. } => bucket,
            _ => &self.bucket,
        };
        VolumeKey::new(format!("s3:{}/{bucket}", self.shared.conn.as_str()))
    }

    /// One batch per 1,000 objects. A folder that doesn't exist is an empty one: S3 doesn't know the difference, and
    /// a folder is gone with its last object. [`stat`](Backend::stat) tells.
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        let mut after = None;
        loop {
            let page = self.page(at, "", 1000, after.as_deref(), cancel)?;
            if sink(page.entries).is_break() || page.next.is_none() {
                return Ok(());
            }
            after = page.next;
        }
    }

    fn stat(&self, at: &Location) -> Result<Entry> {
        let (bucket, key) = self.parts(at)?;
        self.look(&Call::browse(&Stop::here()), bucket, key)
            .map_err(|e| Error::from(e).at(at))
    }

    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        let (bucket, key) = self.object(at)?;
        match Download::open(self.client().clone(), bucket.clone(), key.into(), range) {
            Ok(download) => Ok(Box::new(download)),
            Err(fault) => Err(Error::from(fault).at(at)),
        }
    }

    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        let (bucket, key) = self.object(at)?;
        let client = self.client().clone();
        Ok(Box::new(Upload::new(
            client,
            bucket.clone(),
            key.into(),
            opt,
        )))
    }

    /// Makes an empty object that ends in `/`. The parent doesn't have to exist.
    fn create_dir(&self, at: &Location) -> Result<()> {
        let (bucket, key) = self.inside(at)?;
        let folder = folder_key(key);
        let stop = Stop::here();
        let call = Call::browse(&stop);
        let make = || {
            let is_there = match self.look(&call, bucket, folder.trim_end_matches('/')) {
                Ok(_) => true,
                Err(fault) if fault.problem == Problem::NotFound => false,
                Err(fault) => return Err(fault),
            };
            if is_there {
                return Err(Problem::AlreadyExists.into());
            }
            let making = Making {
                metadata: vec![("content-type".into(), "application/x-directory".into())],
                ..Making::default()
            };
            self.client()
                .put(&call, (bucket, &folder), &[], &making, false)
        };
        make().map_err(|e| Error::from(e).at(at))
    }

    /// Deleting what isn't there succeeds, as S3 has it.
    fn delete(&self, at: &Location) -> Result<()> {
        let (bucket, key) = self.inside(at)?;
        let call = Call::browse(&Stop::here());
        let client = self.client();
        let failed = |fault: Fault| Error::from(fault).at(at);
        if key.ends_with('/') {
            let page = client
                .list(&call, bucket, key, false, 2, None)
                .map_err(failed)?;
            if page.objects.iter().any(|object| object.key != key) {
                return Err(Error::from_windows(145).at(at)); // ERROR_DIR_NOT_EMPTY
            }
        }
        client.delete(&call, bucket, key).map_err(failed)
    }

    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        let mut targets = Vec::with_capacity(items.len());
        for item in items {
            // All are looked at before the first is deleted. A bucket with everything in it is refused here too.
            let (bucket, key) = self.inside(item)?;
            targets.push((&**bucket, key));
        }
        let stop = Stop::here().and(cancel);
        let failed = delete::delete(self.client(), &targets, &stop)?;
        if let Some(last) = items.last() {
            _ = progress(items.len() as u64, last); // too late to stop
        }
        Ok(failed
            .into_iter()
            .map(|(bucket, key, fault)| {
                let at = Location::S3 {
                    conn: self.shared.conn.clone(),
                    bucket: bucket.into(),
                    key: key.into(),
                };
                let error = Error::from(fault).at(&at);
                (at, error)
            })
            .collect())
    }

    /// Between any two buckets of a connection, with everything that belongs to the object. A copy of up to 256 MB is
    /// one request that can't be stopped once it has begun.
    fn copy_native(
        &self,
        from: &Location,
        to: &Location,
        replace: bool,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        if replace {
            // Whoever wants to replace reads and writes: the copy below refuses an existing target.
            return Err(Error::unsupported().at(from));
        }
        let (from_bucket, from_key) = self.object(from)?;
        let (to_bucket, to_key) = self.object(to)?;
        let source = (&**from_bucket, from_key);
        let target = (&**to_bucket, to_key);
        let stop = Stop::here().and(cancel);
        copy::copy(self.client(), source, target, &stop, progress).map_err(|fault| {
            let is_target = matches!(fault.problem, Problem::AlreadyExists | Problem::NoSpace);
            Error::from(fault).at(if is_target { to } else { from })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(folder_key(""), "");
        assert_eq!(folder_key("a/b"), "a/b/");
        assert_eq!(folder_key("a/b/"), "a/b/");
        assert_eq!(last_part("a/b/"), "b");
        assert_eq!(last_part("a/b"), "b");
        assert_eq!(last_part("b"), "b");
    }

    #[test]
    fn archived_objects_are_marked() {
        let entry = |class: &str| {
            object_entry(
                "x",
                &Object {
                    storage_class: class.into(),
                    ..Object::default()
                },
            )
        };
        assert!(entry("GLACIER").attrs.is_dehydrated());
        assert!(entry("DEEP_ARCHIVE").attrs.is_dehydrated());
        for class in ["", "STANDARD", "GLACIER_IR", "SOMETHING"] {
            assert!(!entry(class).attrs.is_dehydrated(), "{class}");
        }
        assert_eq!(
            StorageClass::from_s3("GLACIER_IR").label(),
            "Glacier Instant"
        );
    }
}
