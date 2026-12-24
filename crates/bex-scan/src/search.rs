//! Finding files by name below a folder, for the search box.
//!
//! Folders near the top come first, so what is close by is found in the first milliseconds, long before a whole drive
//! has been read. There is no index: a drive with half a million files takes about a second.

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::Backends,
    dir::{Fit, Matcher, ViewOptions},
    entry::Entry,
    error::Error,
    job::Cancel,
    location::Location,
};
use parking_lot::Mutex;

use crate::{
    source::{Source, can_enter},
    walk::{Visit, Walk},
};

/// Hits are handed over when a thread has so many of them…
const BATCH: usize = 64;
/// …or has had one for so long.
const BATCH_TIME: Duration = Duration::from_millis(20);
/// In a folder with a hundred thousand files, hits are handed over also while it is being read.
const BIG_BATCH: usize = 1024;

/// Folders down to this depth are searched before all others, level by level. Going on like that to the bottom would find
/// nothing sooner that anyone would call near, and keep every folder of a drive in a list.
const NEAR: u32 = 4;

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// Words that must all be in the name, in any order and any case. A word with `*` or `?` must match all of it. The
    /// same as [`ViewOptions::filter`], so a folder's own list and the search agree.
    pub text: String,
    /// Find hidden items, and look into hidden folders.
    pub show_hidden: bool,
    /// The same for Windows' own protected files. Needs `show_hidden` as well.
    pub show_protected: bool,
    /// Leave out what is directly in the place that is searched, because the list has filtered that by itself already
    /// and shows it. Folders there are still looked into.
    pub only_below: bool,
}

/// Something that was found.
#[derive(Clone, Debug)]
pub struct Hit {
    /// The folder it is in. Hits of one folder share it.
    pub folder: Arc<Location>,
    /// The file or folder.
    pub entry: Entry,
    /// How well it fits, for sorting by relevance.
    pub fit: Fit,
}

/// What a search says.
#[derive(Clone, Debug)]
pub enum Found {
    /// More results, in no particular order.
    Hits(Vec<Hit>),
    /// That was all. Never comes after [`Search::stop`].
    Done(Summary),
}

/// How far a search is, or how it ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Files and folders that were found.
    pub hits: u64,
    /// Folders that were read.
    pub folders: u64,
    /// Folders that couldn't be.
    pub unreadable: u32,
    /// Why a place itself couldn't be searched, if so.
    pub error: Option<Error>,
    /// How long it has been going on, or took.
    pub took: Duration,
}

/// A running search. Dropping it ends it, so a new query replaces the old one by taking its place.
///
/// ```no_run
/// # use bex_core::{backend::Backends, location::Location};
/// # use bex_scan::{Found, Query, Search};
/// # let backends = Backends::new();
/// let place = Location::parse(r"C:\Users\sam").unwrap();
/// let query = Query { text: "report *.pdf".into(), ..Query::default() };
/// let search = Search::start(&backends, vec![place], query, |found| match found {
///     Found::Hits(hits) => { /* send to a channel that the UI waits on */ }
///     Found::Done(summary) => {}
/// });
/// ```
pub struct Search(Arc<Shared>);

struct Shared {
    matcher: Option<Matcher>,
    view: ViewOptions,
    only_below: bool,
    cancel: Cancel,
    found: Box<dyn Fn(Found) + Send + Sync>,
    since: Instant,
    took: Mutex<Option<Duration>>,
    hits: AtomicU64,
    folders: AtomicU64,
    unreadable: AtomicU32,
    error: Mutex<Option<Error>>,
    /// Places that are still being searched.
    open: AtomicUsize,
    /// `Done` was sent.
    done: AtomicBool,
}

impl Search {
    /// Searches one or more places with everything below them: a folder, or all drives.
    ///
    /// `found` is called on the `bex-find` threads, by several at once. It must only pass on what it gets. After
    /// [`stop`](Self::stop) or dropping, a call that is on its way may still come, so tell searches apart by a number.
    pub fn start(
        backends: &Backends,
        places: Vec<Location>,
        query: Query,
        found: impl Fn(Found) + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            matcher: Matcher::new(&query.text),
            view: ViewOptions {
                show_hidden: query.show_hidden,
                show_protected: query.show_protected,
                ..ViewOptions::default()
            },
            only_below: query.only_below,
            cancel: Cancel::new(),
            found: Box::new(found),
            since: Instant::now(),
            took: Mutex::new(None),
            hits: AtomicU64::new(0),
            folders: AtomicU64::new(0),
            unreadable: AtomicU32::new(0),
            error: Mutex::new(None),
            // One more, for the thread that starts the others.
            open: AtomicUsize::new(places.len() + 1),
            done: AtomicBool::new(false),
        });
        // Looking up a backend can mean connecting to a server.
        let (starter, backends) = (shared.clone(), backends.clone());
        let spawned = thread::Builder::new()
            .name("bex-find".into())
            .spawn(move || {
                for place in places {
                    starter.search(&backends, place);
                }
                starter.finish_one();
            });
        if let Err(e) = spawned {
            *shared.error.lock() = Some(e.into());
            *shared.took.lock() = Some(Duration::ZERO);
        }
        Self(shared)
    }

    /// Ends it. What was found is good, but nothing says [`Found::Done`].
    pub fn stop(&self) {
        self.0.cancel.cancel();
        self.0
            .took
            .lock()
            .get_or_insert_with(|| self.0.since.elapsed());
    }

    /// Whether more may be found.
    pub fn is_running(&self) -> bool {
        self.0.took.lock().is_none()
    }

    /// How far it is.
    pub fn summary(&self) -> Summary {
        self.0.summary()
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop();
    }
}

impl fmt::Debug for Search {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Search").field(&self.summary()).finish()
    }
}

impl Shared {
    fn search(self: &Arc<Self>, backends: &Backends, place: Location) {
        if self.matcher.is_none() || self.cancel.is_cancelled() {
            return self.finish_one();
        }
        let source = match Source::find(backends, &place) {
            Ok(source) => source,
            Err(e) => {
                self.error.lock().get_or_insert(e);
                return self.finish_one();
            }
        };
        let threads = source.threads();
        let (finder, done) = (self.clone(), self.clone());
        let walk = Walk::new(
            "bex-find",
            threads,
            |job: &Job| job.depth < NEAR,
            self.cancel.clone(),
            move || Finder {
                shared: finder.clone(),
                source: source.clone(),
                hits: Vec::new(),
                oldest: None,
                buffer: Vec::new(),
                folded: Vec::new(),
            },
            move || done.finish_one(),
        );
        let first = Job {
            at: Arc::new(place),
            depth: 0,
        };
        if let Err(e) = walk.add([first]) {
            self.error.lock().get_or_insert(e);
            self.finish_one();
        }
    }

    fn finish_one(&self) {
        let last = self.open.fetch_sub(1, Relaxed) == 1;
        if last && !self.cancel.is_cancelled() && !self.done.swap(true, Relaxed) {
            self.took.lock().get_or_insert_with(|| self.since.elapsed());
            (self.found)(Found::Done(self.summary()));
        }
    }

    fn summary(&self) -> Summary {
        Summary {
            hits: self.hits.load(Relaxed),
            folders: self.folders.load(Relaxed),
            unreadable: self.unreadable.load(Relaxed),
            error: self.error.lock().clone(),
            took: self.took.lock().unwrap_or_else(|| self.since.elapsed()),
        }
    }
}

/// A folder to look into.
struct Job {
    at: Arc<Location>,
    /// How many folders are between it and the place that is searched. That one has 0.
    depth: u32,
}

/// A `bex-find-n` thread.
struct Finder {
    shared: Arc<Shared>,
    source: Source,
    hits: Vec<Hit>,
    /// Since when `hits` isn't empty.
    oldest: Option<Instant>,
    buffer: Vec<u64>,
    folded: Vec<u8>,
}

impl Visit<Job> for Finder {
    fn visit(&mut self, job: Job, found: &mut Vec<Job>) {
        let shared = self.shared.clone();
        let Some(matcher) = &shared.matcher else {
            return;
        };
        let report = job.depth > 0 || !shared.only_below;
        let (hits, oldest, folded) = (&mut self.hits, &mut self.oldest, &mut self.folded);
        let mut look = |entry: Entry, _on_disk: u64| {
            if shared.view.hides(entry.attrs) {
                return;
            }
            if can_enter(&entry)
                && let Some(at) = job.at.child(entry.name.as_ref(), entry.kind)
            {
                found.push(Job {
                    at: Arc::new(at),
                    depth: job.depth + 1,
                });
            }
            if report && let Some(fit) = matcher.fit(entry.name.as_ref(), folded) {
                oldest.get_or_insert_with(Instant::now);
                hits.push(Hit {
                    folder: job.at.clone(),
                    entry,
                    fit,
                });
                if hits.len() >= BIG_BATCH {
                    *oldest = None;
                    shared.hand_over(hits);
                }
            }
        };
        let read = self
            .source
            .list(&job.at, &mut self.buffer, &shared.cancel, &mut look);
        shared.folders.fetch_add(1, Relaxed);
        match read {
            Err(e) if e.is_cancelled() => {}
            Err(e) if job.depth == 0 => _ = shared.error.lock().get_or_insert(e),
            Err(_) => _ = shared.unreadable.fetch_add(1, Relaxed),
            Ok(()) => {}
        }
        let waited = self.oldest.is_some_and(|at| at.elapsed() >= BATCH_TIME);
        if self.hits.len() >= BATCH || waited || self.source.is_slow() {
            self.idle();
        }
    }

    fn idle(&mut self) {
        self.oldest = None;
        self.shared.hand_over(&mut self.hits);
    }
}

impl Shared {
    fn hand_over(&self, hits: &mut Vec<Hit>) {
        let hits = std::mem::take(hits);
        if !hits.is_empty() && !self.cancel.is_cancelled() {
            self.hits.fetch_add(hits.len() as u64, Relaxed);
            (self.found)(Found::Hits(hits));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use bex_core::{
        backend::Caps,
        entry::Attrs,
        error::ErrorKind,
        location::Scheme,
        testing::{MemBackend, Op, at},
    };

    use super::*;

    const WAIT: Duration = Duration::from_secs(20);

    struct Test {
        disk: MemBackend,
        backends: Backends,
    }

    impl Test {
        fn new(files: &[&str]) -> Self {
            let disk = MemBackend::new();
            for path in files {
                disk.add_file(&at(path), "x");
            }
            let backends = Backends::new();
            for scheme in [Scheme::Local, Scheme::S3] {
                let disk = disk.clone();
                backends.register(scheme, move |_, _| Ok(Arc::new(disk.clone())));
            }
            Self { disk, backends }
        }

        fn start(&self, places: &[&str], query: Query) -> (Search, Receiver<Found>) {
            let (tx, rx) = channel();
            let places = places.iter().map(|place| at(place)).collect();
            let found = move |found| _ = tx.send(found);
            (Search::start(&self.backends, places, query, found), rx)
        }

        /// Paths of everything that is found, in the order of paths.
        fn find(&self, place: &str, query: Query) -> (Vec<String>, Summary) {
            let (search, rx) = self.start(&[place], query);
            let mut paths = Vec::new();
            loop {
                match rx.recv_timeout(WAIT).unwrap() {
                    Found::Hits(hits) => paths.extend(hits.iter().map(path)),
                    Found::Done(summary) => {
                        assert!(!search.is_running());
                        assert_eq!(summary, search.summary());
                        assert_eq!(summary.hits, paths.len() as u64);
                        paths.sort();
                        return (paths, summary);
                    }
                }
            }
        }
    }

    fn path(hit: &Hit) -> String {
        let Entry { name, kind, .. } = &hit.entry;
        hit.folder.child(name.as_ref(), *kind).unwrap().to_string()
    }

    fn text(text: &str) -> Query {
        Query {
            text: text.into(),
            ..Query::default()
        }
    }

    const FILES: &[&str] = &[
        r"C:\Report.txt",
        r"C:\a\annual report.pdf",
        r"C:\a\b\c\Reports\2024.pdf",
        r"C:\a\b\old\pdf reporting.doc",
        r"C:\secret\report.pdf",
        r"D:\report",
    ];

    #[test]
    fn words_and_wildcards() {
        let test = Test::new(FILES);
        let (paths, summary) = test.find(r"C:\", text("report"));
        assert_eq!(
            paths,
            [
                r"C:\Report.txt",
                r"C:\a\annual report.pdf",
                r"C:\a\b\c\Reports",
                r"C:\a\b\old\pdf reporting.doc",
                r"C:\secret\report.pdf",
            ]
        );
        assert_eq!((summary.folders, summary.unreadable), (7, 0));
        let (paths, _) = test.find(r"C:\a", text("PDF rep"));
        assert_eq!(
            paths,
            [r"C:\a\annual report.pdf", r"C:\a\b\old\pdf reporting.doc"]
        );
        assert_eq!(test.find(r"C:\", text("*.pdf")).0.len(), 3);
        assert_eq!(
            test.find(r"C:\", text("20?4.*")).0,
            [r"C:\a\b\c\Reports\2024.pdf"]
        );
        assert_eq!(test.find(r"C:\", text("  ")).0, [""; 0]);
        assert_eq!(
            test.find("s3://b/", text("x")).1.error.map(|e| e.kind()),
            Some(ErrorKind::NotFound)
        );
    }

    #[test]
    fn how_well() {
        let test = Test::new(FILES);
        let (_search, rx) = test.start(&[r"C:\a"], text("report"));
        let mut starts = Vec::new();
        while let Found::Hits(hits) = rx.recv_timeout(WAIT).unwrap() {
            starts.extend(hits.iter().filter(|hit| hit.fit == Fit::Starts).map(path));
        }
        assert_eq!(starts, [r"C:\a\b\c\Reports"]);
    }

    #[test]
    fn only_below_and_several_places() {
        let test = Test::new(FILES);
        let query = Query {
            only_below: true,
            ..text("report")
        };
        assert_eq!(test.find(r"C:\", query.clone()).0.len(), 4);
        assert_eq!(test.find(r"C:\a", query).0.len(), 2);
        let (_search, rx) = test.start(&[r"C:\", r"D:\", r"C:\nowhere"], text("report"));
        let mut hits = 0;
        let summary = loop {
            match rx.recv_timeout(WAIT).unwrap() {
                Found::Hits(more) => hits += more.len(),
                Found::Done(summary) => break summary,
            }
        };
        assert_eq!((hits, summary.hits), (6, 6));
        assert!(summary.error.is_some());
        assert!(rx.recv_timeout(Duration::from_millis(30)).is_err(), "once");
    }

    #[test]
    fn what_is_left_out() {
        let test = Test::new(FILES);
        let mark = |path: &str, attrs| test.disk.edit(&at(path), |e| e.attrs |= attrs);
        mark(r"C:\secret", Attrs::HIDDEN);
        mark(r"C:\a\b\old", Attrs::LINK | Attrs::JUNCTION);
        mark(r"C:\a\b\c", Attrs::HIDDEN | Attrs::SYSTEM);
        let find = |hidden, protected| {
            let query = Query {
                show_hidden: hidden,
                show_protected: protected,
                ..text("report")
            };
            test.find(r"C:\", query).0.len()
        };
        assert_eq!(find(false, false), 2);
        assert_eq!(find(true, false), 3);
        assert_eq!(find(true, true), 4);
        test.disk
            .refuse(&at(r"C:\a\b"), Some(ErrorKind::AccessDenied));
        let (paths, summary) = test.find(r"C:\", text("report"));
        assert_eq!((paths.len(), summary.unreadable), (2, 1));
    }

    /// What is near the top comes first, however much there is below another folder.
    #[test]
    fn nearest_first() {
        let deep: Vec<_> = (0..200).map(|i| format!(r"C:\a\{i}\x\report")).collect();
        let files: Vec<_> = deep
            .iter()
            .map(String::as_str)
            .chain([r"C:\z\report"])
            .collect();
        let test = Test::new(&files);
        // One thread, as for a hard disk. With more, which of them reports first is up to chance.
        test.disk.set_caps(Caps {
            seek_penalty: true,
            ..Caps::default()
        });
        let (_search, rx) = test.start(&[r"C:\"], text("report"));
        let Found::Hits(hits) = rx.recv_timeout(WAIT).unwrap() else {
            panic!("nothing found")
        };
        assert_eq!(path(&hits[0]), r"C:\z\report");
    }

    #[test]
    fn stopping() {
        let test = Test::new(FILES);
        let gate = test.disk.stall(Op::List, 3);
        let (search, rx) = test.start(&[r"C:\"], text("report"));
        gate.wait();
        assert!(search.is_running());
        search.stop();
        assert!(!search.is_running());
        let took = search.summary().took;
        gate.release();
        while let Ok(found) = rx.recv_timeout(Duration::from_millis(50)) {
            assert!(matches!(found, Found::Hits(_)), "{found:?}");
        }
        assert_eq!(search.summary().took, took);
    }

    #[test]
    fn a_large_folder_comes_in_parts() {
        let files: Vec<_> = (0..5000).map(|i| format!("s3://bucket/{i}")).collect();
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let test = Test::new(&files);
        let (_search, rx) = test.start(&["s3://bucket/"], text("1"));
        let mut parts = Vec::new();
        while let Found::Hits(hits) = rx.recv_timeout(WAIT).unwrap() {
            parts.push(hits.len());
        }
        let expected = files.iter().filter(|name| name[12..].contains('1')).count();
        assert_eq!(parts.iter().sum::<usize>(), expected);
        assert!(parts.len() > 1 && parts.iter().all(|part| *part <= BIG_BATCH));
    }
}
