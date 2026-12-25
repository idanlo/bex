//! The one walk of a search: it reads the open folder and everything below it, and keeps the names, so that the next
//! letter only looks through what is there and goes on with what still arrives.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ops::ControlFlow,
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    Entry, Kind, Location, Name, NameRef, Time,
    backend::{Backend, Backends},
    dir::{Fit, Matcher, Snapshot, ViewOptions},
    entry::Attrs,
    error::{Error, Result},
    job::Cancel,
};
use parking_lot::{Condvar, Mutex};

/// What the names of one search may take, in bytes. About 1.2 million items. What comes after that is read again for
/// every word.
pub(super) const MEMORY: usize = 96 << 20;
/// Before the folders below are read on a server. Somebody who types a word and somebody who only passes the box cost it
/// the same otherwise.
const SERVER_WAIT: Duration = Duration::from_millis(150);
/// Folders that are read at the same time on a server: they only wait.
const SERVER_READERS: usize = 12;
/// What a folder that waits to be read takes, about.
const WAITING_FOLDER: usize = 160;
/// Rows that are handed over together, of a folder that is known already.
const TOGETHER: usize = 4096;

/// Folders that are read at the same time on a disk of this PC. With more of them the letters appear late, and it is
/// hardly quicker.
fn local_readers() -> usize {
    let cores = thread::available_parallelism().map_or(2, |cores| cores.get());
    (cores / 2).clamp(2, 4)
}

/// Some of what is in a folder, in a small form.
pub(super) struct Part {
    pub folder: Arc<Location>,
    /// One after the other.
    names: Box<[u8]>,
    rows: Box<[Row]>,
}

struct Row {
    size: u64,
    modified: Time,
    created: Time,
    attrs: Attrs,
    /// Where its name ends. It begins where the one before ends.
    end: u32,
    kind: Kind,
}

impl Part {
    fn new(folder: Arc<Location>, entries: &[Entry]) -> Self {
        let bytes = entries.iter().map(|entry| entry.name.as_bytes().len());
        let mut names = Vec::with_capacity(bytes.sum());
        let rows = entries.iter().map(|entry| {
            names.extend_from_slice(entry.name.as_bytes());
            Row {
                size: entry.size,
                modified: entry.modified,
                created: entry.created,
                attrs: entry.attrs,
                end: names.len() as u32,
                kind: entry.kind,
            }
        });
        let rows = rows.collect();
        Self {
            folder,
            names: names.into(),
            rows,
        }
    }

    /// What it takes in memory. Its folder is counted with every part, although they share it.
    fn bytes(&self) -> usize {
        size_of::<Self>() + self.names.len() + size_of_val(&*self.rows) + WAITING_FOLDER
    }

    fn items(&self) -> impl Iterator<Item = (NameRef<'_>, &Row)> {
        let mut from = 0;
        self.rows.iter().filter_map(move |row| {
            let end = row.end as usize;
            let name = NameRef::from_wtf8(&self.names[from..end]);
            from = end;
            Some((name?, row))
        })
    }

    /// The items whose names match, the best first.
    pub fn matching(&self, matcher: &Matcher, plain: &mut Vec<u8>) -> Vec<Entry> {
        let (mut best, mut others) = (Vec::new(), Vec::new());
        for (name, row) in self.items() {
            let list = match matcher.fit(name, plain) {
                Some(Fit::Starts) => &mut best,
                Some(Fit::Contains) => &mut others,
                None => continue,
            };
            list.push(Entry {
                size: row.size,
                modified: row.modified,
                created: row.created,
                attrs: row.attrs,
                ..Entry::new(name.to_name(), row.kind)
            });
        }
        best.append(&mut others);
        best
    }
}

/// A walk, for whoever wants it to go on. It ends with this.
pub(super) struct Walk(Option<Arc<Reading>>);

/// What a walk reads, for its threads and for whoever looks through it.
pub(super) struct Reading {
    top: Arc<Location>,
    began: Instant,
    options: ViewOptions,
    limit: usize,
    cancel: Cancel,
    backend: OnceLock<(Arc<dyn Backend>, usize)>,
    state: Mutex<State>,
    /// There are folders to read, or none any more.
    folders: Condvar,
    /// There are names to look through, or none any more.
    names: Condvar,
    /// Nobody reads any more.
    end: Condvar,
}

#[derive(Default)]
struct State {
    parts: Vec<Arc<Part>>,
    bytes: usize,
    /// The folders that nobody has read yet.
    waiting: VecDeque<Arc<Location>>,
    /// Folders that are being read. More can come out of them.
    busy: usize,
    /// Threads that read, or that prepare it.
    threads: usize,
    /// Nobody wants more for now: the word has as many results as anybody looks through.
    rests: bool,
    /// It has reached its limit, and keeps nothing more.
    full: bool,
    /// Folders of which only a part was kept. They are waiting too.
    cut: Vec<Arc<Location>>,
    /// Folders that could not be opened.
    unread: usize,
    failed: Option<Error>,
    /// When the last thread ended.
    ended: Option<Instant>,
}

impl State {
    fn is_complete(&self) -> bool {
        self.threads == 0 && self.waiting.is_empty() && self.failed.is_none()
    }
}

/// What is left when a walk has reached its limit.
pub(super) struct Rest {
    pub backend: Arc<dyn Backend>,
    pub readers: usize,
    pub folders: VecDeque<Arc<Location>>,
    /// What was kept of folders that are read again.
    pub known: HashMap<Arc<Location>, HashSet<Name>>,
}

/// How a walk stands.
pub(super) struct Standing {
    /// Everything was read and kept.
    pub complete: bool,
    /// Since when nothing has been read. `None` while something is.
    pub since: Option<Instant>,
    /// Since when some of it is known.
    pub began: Option<Instant>,
}

impl Walk {
    /// Starts to read. `here`: what is in the folder itself, if that is known.
    pub fn start(
        backends: Backends,
        top: Location,
        here: Option<Arc<Snapshot>>,
        options: ViewOptions,
        limit: usize,
    ) -> Self {
        let reading = Arc::new(Reading {
            top: Arc::new(top),
            began: Instant::now(),
            options,
            limit,
            cancel: Cancel::new(),
            backend: OnceLock::new(),
            state: Mutex::new(State {
                threads: 1,
                ..State::default()
            }),
            folders: Condvar::new(),
            names: Condvar::new(),
            end: Condvar::new(),
        });
        let first = reading.clone();
        let started = thread::Builder::new()
            .name("bex-search".into())
            .spawn(move || first.begin(&backends, here));
        if let Err(error) = started {
            let mut state = reading.state.lock();
            (state.threads, state.failed) = (0, Some(error.into()));
        }
        Self(Some(reading))
    }

    pub fn reading(&self) -> Option<&Arc<Reading>> {
        self.0.as_ref()
    }

    pub fn standing(&self) -> Standing {
        let Some(reading) = &self.0 else {
            return Standing {
                complete: false,
                since: None,
                began: None,
            };
        };
        let state = reading.state.lock();
        Standing {
            complete: state.is_complete(),
            since: state.ended.filter(|_| state.threads == 0),
            began: Some(reading.began),
        }
    }

    /// Reads nothing more. What it knows stays.
    pub fn end(&self) {
        if let Some(reading) = &self.0 {
            reading.cancel.cancel();
            reading.wake_all();
        }
    }

    /// Whether it leaves out what these options leave out.
    pub fn is_for(&self, options: &ViewOptions) -> bool {
        self.0.as_ref().is_some_and(|reading| {
            let own = &reading.options;
            (own.show_hidden, own.show_protected) == (options.show_hidden, options.show_protected)
        })
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        let Some(reading) = self.0.take() else {
            return;
        };
        reading.cancel.cancel();
        reading.wake_all();
        // Letting go of half a million names takes a while. Whoever is the last does it, and that must not be the window.
        if reading.state.lock().parts.len() > 100 {
            let spawned = thread::Builder::new()
                .name("bex-search-end".into())
                .spawn(move || drop(reading));
            if let Err(error) = spawned {
                log::debug!("names of a search are freed here: {error}");
            }
        }
    }
}

impl Reading {
    /// Wakes whoever waits, to look at its cancel flag. The lock is needed: between looking and waiting it is held.
    pub fn wake_all(&self) {
        let _state = self.state.lock();
        self.folders.notify_all();
        self.names.notify_all();
        self.end.notify_all();
    }

    /// The first thread: the folder itself, and then those below with others.
    fn begin(self: &Arc<Self>, backends: &Backends, here: Option<Arc<Snapshot>>) {
        let mut buffer = Vec::new();
        match self.prepare(backends, here, &mut buffer) {
            Ok(readers) => {
                _ = self.backend.set(readers);
                self.go_on();
                self.read_all();
            }
            Err(error) => {
                let mut state = self.state.lock();
                state.threads -= 1;
                state.failed = Some(error);
                state.ended = Some(Instant::now());
                self.names.notify_all();
                self.end.notify_all();
            }
        }
    }

    fn prepare(
        &self,
        backends: &Backends,
        here: Option<Arc<Snapshot>>,
        buffer: &mut Vec<u64>,
    ) -> Result<(Arc<dyn Backend>, usize)> {
        if let Some(here) = &here {
            for from in (0..here.len()).step_by(TOGETHER) {
                let rows = here.rows(from..(from + TOGETHER).min(here.len()));
                let Some(below) = self.keep(&self.top, rows.map(|r| r.to_entry()).collect()) else {
                    break;
                };
                self.state.lock().waiting.extend(below);
            }
        }
        // For an archive this opens the file.
        let backend = backends.for_location(&self.top)?;
        if here.is_none() {
            let below = self.read(&*backend, &self.top, buffer)?;
            self.state.lock().waiting.extend(below);
        }
        let known = here.and_then(|here| here.caps());
        let remote = known.unwrap_or_else(|| backend.caps()).remote;
        if remote {
            let mut state = self.state.lock();
            let until = Instant::now() + SERVER_WAIT;
            while !self.cancel.is_cancelled()
                && !self.folders.wait_until(&mut state, until).timed_out()
            {}
        }
        self.cancel.check()?;
        let readers = match remote {
            true => SERVER_READERS,
            false => local_readers(),
        };
        Ok((backend, readers))
    }

    /// Starts as many threads as are missing. Also after it has rested.
    pub fn go_on(self: &Arc<Self>) {
        let mut state = self.state.lock();
        state.rests = false;
        let Some(&(_, readers)) = self.backend.get() else {
            return; // the first thread is not so far, or has failed
        };
        if state.full || self.cancel.is_cancelled() || state.waiting.is_empty() {
            return;
        }
        while state.threads < readers {
            let reader = self.clone();
            let started = thread::Builder::new()
                .name("bex-search".into())
                .spawn(move || reader.read_all());
            if let Err(error) = started {
                // Fewer of them find the same.
                log::debug!("one thread less for a search: {error}");
                if state.threads == 0 {
                    state.failed = Some(error.into());
                }
                return;
            }
            state.threads += 1;
        }
    }

    /// Reads folders until none is left. What is near comes first.
    fn read_all(&self) {
        let mut buffer = Vec::new();
        let mut state = self.state.lock();
        while let Some((backend, _)) = self.backend.get() {
            if self.cancel.is_cancelled() || state.rests || state.full {
                break;
            }
            let Some(folder) = state.waiting.pop_front() else {
                if state.busy == 0 {
                    break;
                }
                self.folders.wait(&mut state);
                continue;
            };
            state.busy += 1;
            drop(state);
            let below = self.read(&**backend, &folder, &mut buffer);
            state = self.state.lock();
            state.busy -= 1;
            match below {
                Ok(below) => state.waiting.extend(below),
                Err(error) if error.is_cancelled() => {}
                Err(error) => {
                    log::debug!("not searched: {error}");
                    state.unread += 1;
                }
            }
            self.folders.notify_all();
        }
        state.threads -= 1;
        if state.threads == 0 {
            state.ended = Some(Instant::now());
            self.end.notify_all();
        }
        self.folders.notify_all();
        self.names.notify_all();
    }

    /// Reads one folder and keeps what is in it. Returns the folders in it.
    fn read(
        &self,
        backend: &dyn Backend,
        folder: &Arc<Location>,
        buffer: &mut Vec<u64>,
    ) -> Result<Vec<Arc<Location>>> {
        let (mut below, mut any) = (Vec::new(), false);
        let listed = backend.list_with(folder, buffer, &self.cancel, &mut |entries| {
            any = true;
            match self.keep(folder, entries) {
                Some(more) => below.extend(more),
                None => return ControlFlow::Break(()),
            }
            ControlFlow::Continue(())
        });
        match listed {
            // What had arrived is good.
            Err(error) if any && !error.is_cancelled() => {
                log::debug!("not all of it was searched: {error}");
                self.state.lock().unread += 1;
                Ok(below)
            }
            other => other.map(|()| below),
        }
    }

    /// Keeps some of what is in a folder. Returns the folders among it that are to be looked into, or `None` when there
    /// is no room any more.
    fn keep(&self, folder: &Arc<Location>, mut entries: Vec<Entry>) -> Option<Vec<Arc<Location>>> {
        // What is in a hidden folder is hidden too, although it doesn't say so itself.
        entries.retain(|entry| !self.options.hides(entry.attrs));
        if entries.is_empty() {
            return Some(Vec::new());
        }
        let part = Part::new(folder.clone(), &entries);
        let below = folders_in(folder, &entries);
        let mut state = self.state.lock();
        let all = state.bytes + part.bytes() + state.waiting.len() * WAITING_FOLDER;
        if state.full || all > self.limit {
            state.full = true;
            if !state.cut.contains(folder) {
                state.cut.push(folder.clone());
                state.waiting.push_front(folder.clone());
            }
            return None;
        }
        state.bytes += part.bytes();
        state.parts.push(Arc::new(part));
        self.names.notify_all();
        Some(below)
    }

    /// The parts behind the first `at`, as soon as there are any. `None` when no more will come, or `is_over` says so.
    pub fn next(&self, at: usize, is_over: impl Fn() -> bool) -> Option<Vec<Arc<Part>>> {
        /// Copying the list of them must not hold up those who read.
        const MANY: usize = 2048;
        let mut state = self.state.lock();
        let ends = || self.cancel.is_cancelled() || is_over();
        while state.parts.len() <= at && state.threads > 0 && !ends() {
            self.names.wait(&mut state);
        }
        let more = state.parts.get(at..).unwrap_or_default();
        let more = more[..more.len().min(MANY)].to_vec();
        (!more.is_empty() && !is_over()).then_some(more)
    }

    /// Lets names gather for so long, unless no more will come or `is_over` says so.
    pub fn gather(&self, time: Duration, is_over: impl Fn() -> bool) {
        let until = Instant::now() + time;
        let mut state = self.state.lock();
        while state.threads > 0
            && !self.cancel.is_cancelled()
            && !is_over()
            && !self.end.wait_until(&mut state, until).timed_out()
        {}
    }

    /// Reads no more until the next word, if this one is still wanted.
    pub fn rest(&self, wanted: &Cancel) {
        let mut state = self.state.lock();
        if !wanted.is_cancelled() {
            state.rests = true;
            self.folders.notify_all();
        }
    }

    /// Whether the folder itself could be read, and how many below it could not.
    pub fn result(&self) -> Result<usize> {
        let state = self.state.lock();
        state.failed.clone().map_or(Ok(state.unread), Err)
    }

    /// What it has not kept. `None` if that is nothing.
    pub fn left(&self) -> Option<Rest> {
        let state = self.state.lock();
        let (backend, readers) = self.backend.get()?;
        if !state.full {
            return None;
        }
        let mut known: HashMap<Arc<Location>, HashSet<Name>> = HashMap::new();
        for part in &state.parts {
            if state.cut.iter().any(|cut| Arc::ptr_eq(cut, &part.folder)) {
                let names = part.items().map(|(name, _)| name.to_name());
                known.entry(part.folder.clone()).or_default().extend(names);
            }
        }
        Some(Rest {
            backend: backend.clone(),
            readers: *readers,
            folders: state.waiting.clone(),
            known,
        })
    }
}

/// The folders among these that are to be looked into. Links are not followed: they can lead in circles, and what they
/// lead to is found where it is.
pub(super) fn folders_in(folder: &Location, entries: &[Entry]) -> Vec<Arc<Location>> {
    let folders = entries
        .iter()
        .filter(|entry| entry.kind.is_container() && !entry.attrs.is_link());
    let folders = folders.filter_map(|entry| folder.child(&entry.name, entry.kind));
    folders.map(Arc::new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::{
        location::Scheme,
        testing::{MemBackend, Op, at},
    };

    /// `folders` of them below `C:\\w`, each with ten files and in the one before.
    fn disk(folders: usize) -> (MemBackend, Backends) {
        let disk = MemBackend::new();
        disk.set_batch(4);
        let mut path = r"C:\w".to_owned();
        for folder in 0..folders {
            path.push_str(&format!("\\d{folder}"));
            for file in 0..10 {
                disk.add_file(&at(&format!("{path}\\f{folder}-{file}.txt")), vec![0; file]);
            }
        }
        let backends = Backends::new();
        let shared: Arc<dyn Backend> = Arc::new(disk.clone());
        backends.register(Scheme::Local, move |_, _| Ok(shared.clone()));
        (disk, backends)
    }

    fn walk(backends: &Backends, limit: usize) -> Walk {
        let options = ViewOptions::default();
        Walk::start(backends.clone(), at(r"C:\w"), None, options, limit)
    }

    fn all(reading: &Reading) -> Vec<String> {
        let (mut at, mut names) = (0, Vec::new());
        while let Some(parts) = reading.next(at, || false) {
            at += parts.len();
            for part in &parts {
                names.extend(part.items().map(|(name, _)| name.display().into_owned()));
            }
        }
        names.sort();
        names
    }

    #[test]
    fn keeps_everything_once() {
        let (disk, backends) = disk(20);
        let walk = walk(&backends, MEMORY);
        let reading = walk.reading().unwrap();
        let names = all(reading);
        assert_eq!(names.len(), 220);
        assert!(names.windows(2).all(|two| two[0] != two[1]));
        assert!(walk.standing().complete && walk.standing().since.is_some());
        assert!(reading.left().is_none());
        let calls = disk.calls(Op::List);
        reading.go_on();
        assert_eq!(all(reading), names);
        assert_eq!(disk.calls(Op::List), calls, "nothing is read twice");
    }

    #[test]
    fn an_entry_comes_back_as_it_was() {
        let mut entry = Entry::file("Report.TXT", 7);
        (entry.modified, entry.created) = (Time::from_filetime(10), Time::from_filetime(20));
        entry.attrs = Attrs::READ_ONLY;
        let entries = [
            Entry::folder("a report"),
            entry.clone(),
            Entry::file("x", 1),
        ];
        let part = Part::new(Arc::new(at(r"C:\w")), &entries);
        let matcher = Matcher::new("report").unwrap();
        let found = part.matching(&matcher, &mut Vec::new());
        assert_eq!(found, [entry, Entry::folder("a report")], "the best first");
        assert!(part.bytes() < 1000);
    }

    #[test]
    fn what_there_is_no_room_for_is_left() {
        let (_, backends) = disk(40);
        let limit = 8000;
        let walk = walk(&backends, limit);
        let reading = walk.reading().unwrap();
        let kept = all(reading);
        assert!(!kept.is_empty() && kept.len() < 440, "{}", kept.len());
        assert!(reading.state.lock().bytes <= limit);
        assert!(!walk.standing().complete);
        let rest = reading.left().unwrap();
        assert!(!rest.folders.is_empty());
        // Another word doesn't make it read on.
        reading.go_on();
        assert_eq!(all(reading), kept);
    }

    #[test]
    fn gathering_ends_with_the_walk() {
        let (disk, backends) = disk(3);
        let gate = disk.stall(Op::List, 2);
        let walk = walk(&backends, MEMORY);
        let reading = walk.reading().unwrap();
        gate.wait();
        let since = Instant::now();
        reading.gather(Duration::from_millis(30), || false);
        assert!(since.elapsed() >= Duration::from_millis(30));
        reading.gather(Duration::from_secs(60), || true);
        drop(gate);
        reading.gather(Duration::from_secs(60), || false);
        assert!(since.elapsed() < Duration::from_secs(20) && walk.standing().complete);
    }

    #[test]
    fn rests_and_goes_on() {
        let (disk, backends) = disk(20);
        let gate = disk.stall(Op::List, 5);
        let walk = walk(&backends, MEMORY);
        let reading = walk.reading().unwrap();
        gate.wait();
        let unwanted = Cancel::new();
        unwanted.cancel();
        reading.rest(&unwanted);
        assert!(!reading.state.lock().rests);
        reading.rest(&Cancel::new());
        drop(gate);
        assert!(all(reading).len() < 220);
        assert!(!walk.standing().complete && walk.standing().since.is_some());
        reading.go_on();
        assert_eq!(all(reading).len(), 220);
        assert!(walk.standing().complete);
    }

    #[test]
    fn ends_with_the_search() {
        let (disk, backends) = disk(20);
        let gate = disk.stall(Op::List, 5);
        let walk = walk(&backends, MEMORY);
        gate.wait();
        let reading = Arc::downgrade(walk.reading().unwrap());
        drop(walk);
        drop(gate);
        for _ in 0..2000 {
            if reading.upgrade().is_none() {
                assert!(disk.calls(Op::List) <= 6);
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("somebody still holds the names");
    }

    #[test]
    fn a_folder_that_is_not_there_is_an_error() {
        let (disk, backends) = disk(2);
        let walk = Walk::start(
            backends.clone(),
            at(r"C:\nowhere"),
            None,
            ViewOptions::default(),
            MEMORY,
        );
        let reading = walk.reading().unwrap();
        assert!(all(reading).is_empty());
        assert!(reading.result().is_err() && !walk.standing().complete);
        // One below it is counted.
        disk.refuse(
            &at(r"C:\w\d0\d1"),
            Some(bex_core::error::ErrorKind::AccessDenied),
        );
        let walk = self::walk(&backends, MEMORY);
        let reading = walk.reading().unwrap();
        assert_eq!(all(reading).len(), 12);
        assert_eq!(reading.result(), Ok(1));
    }

    #[test]
    fn a_server_is_asked_by_more_at_once() {
        let (disk, backends) = disk(1);
        disk.set_caps(bex_core::Caps {
            remote: true,
            ..disk.caps()
        });
        let since = Instant::now();
        let walk = walk(&backends, MEMORY);
        assert_eq!(all(walk.reading().unwrap()).len(), 11);
        assert!(since.elapsed() >= SERVER_WAIT);
        assert_eq!(walk.reading().unwrap().backend.get().unwrap().1, 12);
        assert!((2..=4).contains(&local_readers()));
    }
}
