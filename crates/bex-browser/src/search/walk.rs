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
/// The most folders that are read at the same time on a server, when it is [`SLOW`].
const SERVER_READERS: usize = 12;
/// The most on one that is quick. While letters are typed it is as many as on a disk of this PC: more of them take the
/// processor from the letters, and from the one who looks through the names.
const QUICK_READERS: usize = 6;
/// So long after the last letter nobody seems to type any more.
const CALM: Duration = Duration::from_millis(300);
/// A server that takes this long to say what is first in a folder keeps those who read waiting. They cost nothing then,
/// and more of them are quicker, also while somebody types.
const SLOW: Duration = Duration::from_millis(5);
/// By so many the slow answers must outnumber the others before there is one more reader. Any server is slow at times.
const SLOW_ANSWERS: usize = 16;
/// What a folder that waits to be read takes, about.
const WAITING_FOLDER: usize = 160;
/// Parts or folders that are copied under the lock at once. Those who read wait for it, and so does the window.
const MANY: usize = 2048;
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
    /// And whether it is on a server.
    backend: OnceLock<(Arc<dyn Backend>, bool)>,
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
    /// How many more answers of a server were slow than not.
    slow: usize,
    /// When the present word was typed.
    typed: Option<Instant>,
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
    /// How many threads there should be.
    fn readers(&self, remote: bool) -> usize {
        let few = local_readers();
        if !remote {
            return few;
        }
        let is_calm = self.typed.is_some_and(|typed| typed.elapsed() >= CALM);
        let many = (few + self.slow.saturating_sub(SLOW_ANSWERS)).min(SERVER_READERS);
        many.max(if is_calm { QUICK_READERS } else { few })
    }

    /// A server has said what is first in a folder.
    fn answered(&mut self, after: Duration) {
        self.slow = match after < SLOW {
            true => self.slow.saturating_sub(1),
            false => (self.slow + 1).min(SLOW_ANSWERS + SERVER_READERS),
        };
    }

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
            Ok(backend) => {
                _ = self.backend.set(backend);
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
    ) -> Result<(Arc<dyn Backend>, bool)> {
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
            let below = self.read(&*backend, &self.top, buffer, &mut || {})?;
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
        Ok((backend, remote))
    }

    /// Starts as many threads as are missing. Also after it has rested.
    pub fn go_on(self: &Arc<Self>) {
        let mut state = self.state.lock();
        state.rests = false;
        state.typed = Some(Instant::now());
        // If there is none, the first thread is not so far, or has failed.
        if let Some((_, remote)) = self.backend.get() {
            self.fill_up(&mut state, *remote);
        }
    }

    fn fill_up(self: &Arc<Self>, state: &mut State, remote: bool) {
        if state.full || self.cancel.is_cancelled() || state.waiting.is_empty() {
            return;
        }
        while state.threads < state.readers(remote) {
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
    fn read_all(self: &Arc<Self>) {
        let mut buffer = Vec::new();
        let mut state = self.state.lock();
        while let Some((backend, remote)) = self.backend.get() {
            if self.cancel.is_cancelled() || state.rests || state.full {
                break;
            }
            if state.threads > state.readers(*remote) {
                break; // somebody types again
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
            let (since, mut after) = (Instant::now(), None);
            let mut answers = || _ = after.get_or_insert_with(|| since.elapsed());
            let below = self.read(&**backend, &folder, &mut buffer, &mut answers);
            answers();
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
            if let Some(after) = after.filter(|_| *remote) {
                state.answered(after);
                if !state.rests {
                    self.fill_up(&mut state, *remote);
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

    /// Reads one folder and keeps what is in it. Returns the folders in it. `answers` is called with every part of it.
    fn read(
        &self,
        backend: &dyn Backend,
        folder: &Arc<Location>,
        buffer: &mut Vec<u64>,
        answers: &mut dyn FnMut(),
    ) -> Result<Vec<Arc<Location>>> {
        let (mut below, mut any) = (Vec::new(), false);
        let listed = backend.list_with(folder, buffer, &self.cancel, &mut |entries| {
            any = true;
            answers();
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
        let (backend, remote) = self.backend.get()?;
        let (cut, readers) = {
            let state = self.state.lock();
            if !state.full {
                return None;
            }
            (state.cut.clone(), state.readers(*remote))
        };
        // At its limit it keeps nothing more, and nobody is reading. So the lists stay as they are between two of these.
        let mut folders = VecDeque::new();
        loop {
            let state = self.state.lock();
            let from = folders.len().min(state.waiting.len());
            let to = (from + MANY).min(state.waiting.len());
            if from == to {
                break;
            }
            folders.extend(state.waiting.range(from..to).cloned());
        }
        let mut known: HashMap<Arc<Location>, HashSet<Name>> = HashMap::new();
        let mut at = 0;
        loop {
            let parts = {
                let state = self.state.lock();
                let more = state.parts.get(at..).unwrap_or_default();
                more[..more.len().min(MANY)].to_vec()
            };
            if parts.is_empty() {
                break;
            }
            at += parts.len();
            for part in parts {
                if cut.iter().any(|cut| Arc::ptr_eq(cut, &part.folder)) {
                    let names = part.items().map(|(name, _)| name.to_name());
                    known.entry(part.folder.clone()).or_default().extend(names);
                }
            }
        }
        Some(Rest {
            backend: backend.clone(),
            readers,
            folders,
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

    /// A server that takes a while to answer.
    struct Slow(MemBackend, Duration);

    impl Backend for Slow {
        fn caps(&self) -> bex_core::Caps {
            self.0.caps()
        }

        fn volume(&self, at: &Location) -> bex_core::backend::VolumeKey {
            self.0.volume(at)
        }

        fn list(
            &self,
            at: &Location,
            cancel: &Cancel,
            sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
        ) -> Result<()> {
            thread::sleep(self.1);
            self.0.list(at, cancel, sink)
        }

        fn stat(&self, at: &Location) -> Result<Entry> {
            self.0.stat(at)
        }

        fn open_read(
            &self,
            at: &Location,
            range: Option<std::ops::Range<u64>>,
        ) -> Result<Box<dyn std::io::Read + Send>> {
            self.0.open_read(at, range)
        }

        fn open_write(
            &self,
            _: &Location,
            _: &bex_core::backend::WriteOpts,
        ) -> Result<Box<dyn bex_core::backend::Sink + '_>> {
            Err(Error::unsupported())
        }

        fn create_dir(&self, _: &Location) -> Result<()> {
            Err(Error::unsupported())
        }

        fn delete(&self, _: &Location) -> Result<()> {
            Err(Error::unsupported())
        }

        fn delete_many(
            &self,
            _: &[Location],
            _: &Cancel,
            _: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
        ) -> Result<Vec<(Location, Error)>> {
            Err(Error::unsupported())
        }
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
    fn a_server_that_is_slow_is_asked_by_more_at_once() {
        let (disk, backends) = disk(1);
        for folder in 0..100 {
            disk.add_dir(&at(&format!(r"C:\w\{folder}")));
        }
        disk.set_caps(bex_core::Caps {
            remote: true,
            ..disk.caps()
        });
        let slow: Arc<dyn Backend> = Arc::new(Slow(disk, SLOW * 2));
        backends.register(Scheme::Local, move |_, _| Ok(slow.clone()));
        let since = Instant::now();
        let walk = walk(&backends, MEMORY);
        let reading = walk.reading().unwrap();
        assert_eq!(all(reading).len(), 111);
        assert!(since.elapsed() >= SERVER_WAIT);
        assert_eq!(reading.state.lock().readers(true), SERVER_READERS);
        assert_eq!(reading.state.lock().readers(false), local_readers());
    }

    #[test]
    fn a_quick_server_is_asked_by_more_when_nobody_types() {
        let mut state = State {
            typed: Some(Instant::now() + Duration::from_secs(60)),
            ..State::default()
        };
        let few = local_readers();
        assert!((2..=4).contains(&few));
        for _ in 0..100 {
            for after in [SLOW, Duration::ZERO, Duration::ZERO] {
                state.answered(after);
            }
        }
        assert_eq!(state.readers(true), few, "it is slow at times only");
        state.typed = Instant::now().checked_sub(CALM);
        assert_eq!(state.readers(true), QUICK_READERS);
        assert_eq!(state.readers(false), few);
        // Slow and quick again.
        (0..100).for_each(|_| state.answered(SLOW));
        assert_eq!(state.readers(true), SERVER_READERS);
        (0..100).for_each(|_| state.answered(Duration::ZERO));
        assert_eq!(state.readers(true), QUICK_READERS);
    }

    #[test]
    fn is_for_those_who_see_the_same() {
        let (_, backends) = disk(1);
        let walk = walk(&backends, MEMORY);
        let options = ViewOptions::default();
        assert!(walk.is_for(&options));
        let other = |show_hidden, show_protected| ViewOptions {
            show_hidden,
            show_protected,
            ..options.clone()
        };
        assert!(!walk.is_for(&other(!options.show_hidden, options.show_protected)));
        assert!(!walk.is_for(&other(options.show_hidden, !options.show_protected)));
    }

    /// The window asks how a walk stands at every letter, and must not wait until half a million names are copied.
    #[test]
    fn copying_what_is_left_holds_up_nobody() {
        let disk = MemBackend::new();
        for file in 0..60_000 {
            disk.add_file(&at(&format!(r"C:\w\{file}.txt")), vec![]);
        }
        disk.set_batch(1000);
        let backends = Backends::new();
        let shared: Arc<dyn Backend> = Arc::new(disk);
        backends.register(Scheme::Local, move |_, _| Ok(shared.clone()));
        let walk = walk(&backends, 2 << 20);
        let reading = walk.reading().unwrap();
        all(reading);
        // The longest that somebody waited, as a part of the time it took. A busy PC holds up everybody at times.
        let waited = (0..20).map(|_| {
            thread::scope(|scope| {
                let left = scope.spawn(|| {
                    let since = Instant::now();
                    assert_eq!(reading.left().unwrap().known.len(), 1);
                    since.elapsed()
                });
                let mut longest = Duration::ZERO;
                while !left.is_finished() {
                    let since = Instant::now();
                    walk.standing();
                    longest = longest.max(since.elapsed());
                }
                longest.as_secs_f64() / left.join().unwrap().as_secs_f64()
            })
        });
        let least = waited.fold(f64::MAX, f64::min);
        assert!(least < 0.3, "{least}");
    }
}
