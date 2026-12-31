//! Disks in memory, a recycle bin among them, and an engine that works with both.

#![allow(dead_code)] // each test program uses a part

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    ops::{ControlFlow, Range},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use bex_core::{
    backend::{Backend, Backends, Caps, Meta, Sink, VolumeKey, WriteOpts},
    entry::{Attrs, Entry, Time},
    error::{Error, ErrorKind, Reason, Result},
    job::{Cancel, JobCtl},
    location::{Location, Scheme},
    path::LocalPath,
    testing::{MemBackend, at},
};
use bex_ops::*;
use bex_platform::{AdminTask, FastOps, Owner, Program, Recyclable, RecycleBin, Recycled};

pub const LONG: Duration = Duration::from_secs(20);

/// Windows' own file operations, on a disk in memory.
pub struct MemFast(pub MemBackend, pub Arc<Crowd>);

/// How many copies of a kind ran at the same time, at most.
#[derive(Default)]
pub struct Crowd {
    /// Whether the program that holds everything has closed, and how often it was asked to.
    pub has_closed: AtomicBool,
    pub asked_to_close: AtomicUsize,
    small: [AtomicUsize; 2],
    large: [AtomicUsize; 2],
    all: [AtomicUsize; 2],
    renames: [AtomicUsize; 2],
    /// How long a server takes for a small file.
    pub small_takes: Mutex<Duration>,
    /// How often somebody was asked to allow something as an administrator.
    pub prompts: AtomicUsize,
    /// They say no.
    pub refuses: std::sync::atomic::AtomicBool,
    /// Called with the original when a copy of it is about to be made.
    pub before_copy: Mutex<Option<Box<Meanwhile>>>,
    /// Called with the target when a file is complete there. An error is what the engine gets to hear.
    pub after_copy: Mutex<Option<Box<Afterwards>>>,
    /// The connection breaks when the first copy to a target that ends like this has made its file and written nothing.
    pub breaks_at: Mutex<Option<&'static str>>,
}

pub type Meanwhile = dyn FnMut(&Location) + Send;
/// Paths, and the content of those that are files.
pub type Everything = Vec<(String, Option<Vec<u8>>)>;
pub type Afterwards = dyn FnMut(&Location) -> Result<()> + Send;

/// On a server, where people may add files and not change them.
pub const ONLY_TAKES: &str = r"\\files\handin";
/// On a server, where people may only read.
pub const ONLY_SHOWS: &str = r"\\files\readonly";
/// Only administrators may delete what is in here.
pub const LOCKED: &str = r"C:\locked";

/// What is called like this is deleted, and goes when some program closes it.
pub const GOING: &str = "going";

impl Crowd {
    /// The connection is lost right after the first file with this name was complete.
    pub fn loses_the_answer(&self, name: &'static str) {
        let mut times = 0;
        *self.after_copy.lock().unwrap() = Some(Box::new(move |to| {
            let is_it = to.to_string().ends_with(name);
            times += usize::from(is_it);
            match is_it && times == 1 {
                true => Err(ErrorKind::Offline.into()),
                false => Ok(()),
            }
        }));
    }

    fn arrived(&self, to: &Location) -> Result<()> {
        match &mut *self.after_copy.lock().unwrap() {
            Some(after) => after(to),
            None => Ok(()),
        }
    }

    /// Small files, those from 1 MiB, and both together.
    pub fn most(&self) -> (usize, usize, usize) {
        let most = |of: &[AtomicUsize; 2]| of[1].load(Relaxed);
        (most(&self.small), most(&self.large), most(&self.all))
    }

    /// How many renames ran at the same time.
    pub fn most_renames(&self) -> usize {
        self.renames[1].load(Relaxed)
    }

    fn during<T>(&self, size: u64, run: impl FnOnce() -> T) -> T {
        let is_large = size >= 1 << 20;
        let of = [if is_large { &self.large } else { &self.small }, &self.all];
        for [now, most] in of {
            most.fetch_max(now.fetch_add(1, Relaxed) + 1, Relaxed);
        }
        if is_large {
            std::thread::sleep(Duration::from_millis(3)); // or none would meet another
        }
        let takes = *self.small_takes.lock().unwrap();
        if !is_large && !takes.is_zero() {
            std::thread::sleep(takes);
        }
        let result = run();
        of.iter().for_each(|[now, _]| {
            now.fetch_sub(1, Relaxed);
        });
        result
    }
}

fn local(path: &LocalPath) -> Location {
    Location::Local(path.clone())
}

impl MemFast {
    fn write(
        &self,
        from: &Location,
        to: &Location,
        entry: &Entry,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let options = WriteOpts {
            replace,
            size_hint: Some(entry.size),
            modified: Some(entry.modified),
        };
        let mut sink = self.0.open_write(to, &options)?;
        let mut source = self.0.open_read(from, None)?;
        let mut content = Vec::new();
        source.read_to_end(&mut content)?;
        for (number, chunk) in content.chunks(1024).enumerate() {
            job.checkpoint()?;
            sink.write_all(chunk)?;
            if progress((number * 1024 + chunk.len()) as u64).is_break() {
                return Err(Error::cancelled());
            }
        }
        sink.commit()?;
        self.1.arrived(to)
    }
}

impl MemFast {
    fn real_path(&self, path: &LocalPath) -> Result<LocalPath> {
        self.0.stat(&local(path))?;
        // `X:\...` is what `subst X: C:\` makes. The disk in memory takes it for another volume, which Windows doesn't.
        // `C:\link` leads to `C:\` as well, and is on one volume with it here too.
        let text = path.display().into_owned();
        let real = text
            .strip_prefix(r"X:\")
            .or_else(|| text.strip_prefix(r"C:\link\"))
            .map_or(text.clone(), |rest| format!(r"C:\{rest}"));
        LocalPath::parse(&real).ok_or_else(Error::unsupported)
    }
}

impl FastOps for MemFast {
    fn rename(&self, from: &LocalPath, to: &LocalPath, replace: bool) -> Result<()> {
        let [now, most] = &self.1.renames;
        most.fetch_max(now.fetch_add(1, Relaxed) + 1, Relaxed);
        std::thread::sleep(Duration::from_micros(100)); // or none would meet another
        let renamed = self.0.rename(&local(from), &local(to), replace);
        now.fetch_sub(1, Relaxed);
        renamed?;
        self.1.arrived(&local(to))
    }

    fn copy(
        &self,
        from: &LocalPath,
        to: &LocalPath,
        replace: bool,
        job: &JobCtl,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        let (from, to) = (local(from), local(to));
        if let Some(meanwhile) = &mut *self.1.before_copy.lock().unwrap() {
            meanwhile(&from);
        }
        let entry = self.0.stat(&from)?;
        if replace {
            self.may_delete(to.local().unwrap())?;
        }
        let breaks = |name: &mut &str| to.to_string().ends_with(*name);
        if self.1.breaks_at.lock().unwrap().take_if(breaks).is_some() {
            self.0.add_file(&to, "");
            return Err(ErrorKind::Offline.into());
        }
        self.1.during(entry.size, || {
            self.write(&from, &to, &entry, replace, job, progress)
        })
    }

    fn copy_link(&self, from: &LocalPath, to: &LocalPath) -> Result<()> {
        let entry = self.0.stat(&local(from))?;
        if entry.kind.is_container() {
            self.0.create_dir(&local(to))?;
        } else {
            self.0
                .open_write(&local(to), &WriteOpts::default())?
                .commit()?;
        }
        self.0.edit(&local(to), |new| new.attrs = entry.attrs);
        Ok(())
    }

    fn is_link(&self, path: &LocalPath) -> Result<bool> {
        Ok(self.0.stat(&local(path))?.attrs.is_link())
    }

    fn may_delete(&self, path: &LocalPath) -> Result<()> {
        let path = path.display();
        let locked = [LOCKED, ONLY_TAKES, ONLY_SHOWS];
        match locked.iter().any(|folder| path.starts_with(folder)) {
            true => Err(ErrorKind::AccessDenied.into()),
            false => Ok(()),
        }
    }

    fn may_add_to(&self, folder: &LocalPath) -> bool {
        !folder.display().starts_with(ONLY_SHOWS)
    }

    fn as_administrator(&self, _: Owner, tasks: &[AdminTask]) -> Result<Vec<Result<()>>> {
        self.1.prompts.fetch_add(1, Relaxed);
        if self.1.refuses.load(Relaxed) {
            return Err(Error::cancelled());
        }
        let run = |task: &AdminTask| match task {
            AdminTask::Delete(path) => {
                let mut all = self.0.tree();
                all.retain(|item| at(item).local().is_some_and(|item| item.is_inside(path)));
                // What is in a folder goes before the folder.
                all.sort_by_key(|item| std::cmp::Reverse(item.len()));
                all.iter().try_for_each(|item| self.0.delete(&at(item)))
            }
            AdminTask::Move {
                from,
                into,
                name,
                replace: false,
            } => (self.0).rename(&local(from), &local(&into.join(name).unwrap()), false),
            AdminTask::Copy {
                from,
                into,
                name,
                replace,
            } => {
                let (from, to) = (local(from), local(&into.join(name).unwrap()));
                let entry = self.0.stat(&from)?;
                self.write(&from, &to, &entry, *replace, &JobCtl::new(), &mut |_| {
                    ControlFlow::Continue(())
                })
            }
            _ => Err(Error::unsupported()),
        };
        Ok(tasks.iter().map(run).collect())
    }

    fn delete(&self, path: &LocalPath) -> Result<()> {
        self.may_delete(path)?;
        if path.display().ends_with(GOING) {
            let refused = Error::from_windows(5).with_reason(Reason::BeingDeleted);
            return Err(refused.at(&local(path)));
        }
        if self.0.stat(&local(path)).is_ok() {
            self.0
                .edit(&local(path), |entry| entry.attrs.remove(Attrs::READ_ONLY));
        }
        self.0.delete(&local(path))
    }

    /// `E:` is a stick with FAT32.
    fn keeps_streams(&self, folder: &LocalPath) -> Result<bool> {
        Ok(folder.drive_letter() != Some('E'))
    }

    fn has_streams(&self, path: &LocalPath) -> Result<bool> {
        Ok(path.display().contains("streams"))
    }

    fn delete_original(
        &self,
        path: &LocalPath,
        known: &Entry,
        copy: &LocalPath,
        _: &JobCtl,
    ) -> Result<()> {
        let now = self.0.stat(&local(path))?;
        let is = |entry: &Entry| (entry.size, entry.modified);
        let copied = self.0.stat(&local(copy)).ok();
        if copied.is_none_or(|copied| is(&copied) != is(&now)) || is(&now) != is(known) {
            return Err(ErrorKind::Changed.into());
        }
        self.0.edit(&local(copy), |new| new.created = now.created);
        self.delete(path)
    }

    fn is_same(&self, a: &LocalPath, b: &LocalPath) -> Result<bool> {
        Ok(self.real_path(a)?.is_same(&self.real_path(b)?))
    }

    fn is_inside(&self, place: &LocalPath, folder: &LocalPath) -> Result<bool> {
        Ok(self.real_path(place)?.is_inside(&self.real_path(folder)?))
    }

    fn used_by(&self, path: &LocalPath) -> Vec<Program> {
        vec![Program {
            name: "PowerPoint".into(),
            id: 7,
            can_close: true,
            holds: path.clone(),
        }]
    }

    fn still_uses(&self, _: &Program) -> bool {
        !self.1.has_closed.load(Relaxed)
    }

    fn close_programs(&self, programs: &[Program], goes_on: &dyn Fn() -> bool) -> bool {
        self.1.asked_to_close.fetch_add(programs.len(), Relaxed);
        for _ in 0..30 {
            if self.1.has_closed.load(Relaxed) || !goes_on() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.1.has_closed.load(Relaxed)
    }
}

/// S3: folders exist by having something in them, so nothing needs a parent.
/// The same disk as seen through a network drive.
struct Share(MemBackend);

impl Backend for Share {
    fn caps(&self) -> Caps {
        Caps {
            remote: true,
            recycle_bin: false,
            ..self.0.caps()
        }
    }
    fn volume(&self, at: &Location) -> VolumeKey {
        self.0.volume(at)
    }
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.0.list(at, cancel, sink)
    }
    fn stat(&self, at: &Location) -> Result<Entry> {
        self.0.stat(at)
    }
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        self.0.open_read(at, range)
    }
    fn open_write(&self, at: &Location, options: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.0.open_write(at, options)
    }
    fn create_dir(&self, at: &Location) -> Result<()> {
        self.0.create_dir(at)
    }
    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()> {
        self.0.set_meta(at, meta)
    }
    fn delete(&self, at: &Location) -> Result<()> {
        self.0.delete(at)
    }
    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        self.0.delete_many(items, cancel, progress)
    }
}

struct Cloud(MemBackend, Arc<Crowd>);

impl Cloud {
    fn above(&self, at: &Location) {
        self.0.add_dir(&at.parent().unwrap());
    }
}

impl Backend for Cloud {
    fn caps(&self) -> Caps {
        self.0.caps()
    }
    fn volume(&self, at: &Location) -> VolumeKey {
        self.0.volume(at)
    }
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.0.list(at, cancel, sink)
    }
    fn stat(&self, at: &Location) -> Result<Entry> {
        self.0.stat(at)
    }
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        self.0.open_read(at, range)
    }
    fn open_write(&self, at: &Location, options: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.above(at);
        if let Some(meanwhile) = &mut *self.1.before_copy.lock().unwrap() {
            meanwhile(at);
        }
        Ok(Box::new(Upload {
            sink: self.0.open_write(at, options)?,
            at: at.clone(),
            crowd: self.1.clone(),
        }))
    }
    fn create_dir(&self, at: &Location) -> Result<()> {
        self.above(at);
        self.0.create_dir(at)
    }
    fn delete(&self, at: &Location) -> Result<()> {
        self.0.delete(at)
    }
    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        self.0.delete_many(items, cancel, progress)
    }
    fn copy_native(
        &self,
        from: &Location,
        to: &Location,
        replace: bool,
        cancel: &Cancel,
        progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<()> {
        self.above(to);
        self.0.copy_native(from, to, replace, cancel, progress)?;
        self.1.arrived(to)
    }
}

struct Upload<'a> {
    sink: Box<dyn Sink + 'a>,
    at: Location,
    crowd: Arc<Crowd>,
}

impl Write for Upload<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.sink.write(data)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.sink.flush()
    }
}

impl Sink for Upload<'_> {
    fn commit(self: Box<Self>) -> Result<()> {
        self.sink.commit()?;
        self.crowd.arrived(&self.at)
    }
}

/// What fits in the bin.
pub const BIN: u64 = 10_000_000;

/// A bin on `C:` only.
pub struct MemBin(pub MemBackend, pub AtomicU64);

fn is_locked(path: &LocalPath) -> bool {
    path.display().starts_with(LOCKED)
}

impl RecycleBin for MemBin {
    fn can_recycle(&self, path: &LocalPath) -> Result<Recyclable> {
        if path.drive_letter() != Some('C') {
            return Ok(Recyclable::NoBin);
        }
        let size = self.0.stat(&local(path))?.size;
        Ok(match size > BIN {
            true => Recyclable::TooLarge,
            false => Recyclable::Yes,
        })
    }

    fn recycle(&self, items: &[LocalPath], job: &JobCtl) -> Result<Vec<Recycled>> {
        let mut done = Vec::new();
        for item in items {
            if job.checkpoint().is_err() {
                break;
            }
            let number = self.1.fetch_add(1, Relaxed);
            let bin = format!(r"C:\$Recycle.Bin\$R{number}");
            let bin = LocalPath::parse(&bin).unwrap();
            let result = match self.can_recycle(item) {
                _ if is_locked(item) => Err(ErrorKind::AccessDenied.into()),
                Ok(Recyclable::Yes) => self.0.rename(&local(item), &local(&bin), false),
                Ok(Recyclable::TooLarge) => Err(Error::because(Reason::TooLarge)),
                Ok(Recyclable::NoBin) => Err(Error::unsupported()),
                Err(e) => Err(e),
            };
            job.stats.add_items(u64::from(result.is_ok()));
            done.push(Recycled {
                from: item.clone(),
                result: result.map(|()| bin),
            });
        }
        Ok(done)
    }

    fn restore(&self, items: &[Recycled]) -> Result<Vec<Result<()>>> {
        Ok(items
            .iter()
            .map(|item| {
                let bin = item.result.as_ref().map_err(Clone::clone)?;
                if is_locked(&item.from) {
                    return Err(ErrorKind::AccessDenied.into());
                }
                self.0.rename(&local(bin), &local(&item.from), false)
            })
            .collect())
    }

    /// Writes a record, which has to be gone when the place is empty.
    fn make_room(&self, items: &[LocalPath], _: &JobCtl) -> Result<Vec<Result<LocalPath>>> {
        let place = |item: &LocalPath| match self.can_recycle(item)? {
            Recyclable::Yes => {
                let number = self.1.fetch_add(1, Relaxed);
                self.0
                    .add_file(&at(&format!(r"C:\$Recycle.Bin\$I{number}")), "record");
                Ok(LocalPath::parse(&format!(r"C:\$Recycle.Bin\$R{number}")).unwrap())
            }
            Recyclable::TooLarge => Err(Error::because(Reason::TooLarge)),
            Recyclable::NoBin => Err(Error::unsupported()),
        };
        Ok(items.iter().map(place).collect())
    }

    fn forget(&self, place: &LocalPath) {
        let record = local(place).to_string().replace(r"Bin\$R", r"Bin\$I");
        self.0
            .delete(&at(&record))
            .expect("there was a record of it");
    }
}

pub struct Lab {
    pub disk: MemBackend,
    pub crowd: Arc<Crowd>,
    pub cloud: MemBackend,
    pub engine: Engine,
}

/// The two ways things can be done: with Windows' help, or by reading and writing.
pub const BOTH: [bool; 2] = [true, false];

impl Lab {
    pub fn new(real_paths: bool) -> Self {
        Self::with(real_paths, |_| {})
    }

    pub fn with(real_paths: bool, change: impl FnOnce(&mut Setup)) -> Self {
        let (disk, cloud) = (MemBackend::new(), MemBackend::new());
        disk.set_caps(Caps {
            recycle_bin: true,
            real_paths,
            rename: true,
            set_times: true,
            write: true,
            ..Caps::default()
        });
        cloud.set_caps(Caps {
            write: true,
            remote: true,
            case_sensitive: true,
            ..Caps::default()
        });
        cloud.set_native_copy(true);
        disk.add_dir(&at(r"C:\$Recycle.Bin"));
        disk.add_dir(&at(r"C:\out"));
        disk.add_dir(&at(r"D:\out"));
        disk.add_dir(&at(r"E:\out"));
        cloud.add_dir(&at("s3://bucket/"));
        let backends = Backends::new();
        let crowd = Arc::<Crowd>::default();
        let (a, b) = (
            Arc::new(disk.clone()),
            Arc::new(Cloud(cloud.clone(), crowd.clone())),
        );
        backends.register(Scheme::Local, move |_, _| Ok(a.clone()));
        backends.register(Scheme::S3, move |_, _| Ok(b.clone()));
        let mut setup = Setup {
            backends,
            fast_ops: Arc::new(MemFast(disk.clone(), crowd.clone())),
            recycle_bin: Arc::new(MemBin(disk.clone(), AtomicU64::new(0))),
            journal: None,
            keep_history: false,
            lanes: None,
            reading: Duration::ZERO,
        };
        change(&mut setup);
        let engine = Engine::new(setup);
        Self {
            disk,
            crowd,
            cloud,
            engine,
        }
    }

    /// The same with everything on network drives, whose files take this long each. `C:` keeps its bin.
    pub fn on_shares(takes: Duration) -> Self {
        let lab = Self::new(true);
        lab.disk.set_caps(Caps {
            remote: true,
            ..lab.disk.caps()
        });
        *lab.crowd.small_takes.lock().unwrap() = takes;
        lab
    }

    /// Only `D:` is a network drive.
    pub fn with_one_share(takes: Duration) -> Self {
        let backends = Backends::new();
        let there = backends.clone();
        let lab = Self::with(true, |setup| {
            let before = std::mem::replace(&mut setup.backends, backends);
            setup
                .backends
                .register(Scheme::S3, move |at, _| before.for_location(at));
        });
        let (disk, share) = (
            Arc::new(lab.disk.clone()),
            Arc::new(Share(lab.disk.clone())),
        );
        there.register(Scheme::Local, move |at, _| {
            Ok(match at.to_string().starts_with("D:") {
                true => share.clone(),
                false => disk.clone(),
            })
        });
        *lab.crowd.small_takes.lock().unwrap() = takes;
        lab
    }

    /// A few folders with something in them, below `C:\in`.
    pub fn tree(&self) {
        for (name, content) in [
            ("a.txt", "a".to_owned()),
            (r"sub\b.txt", "bb".repeat(3000)),
            (r"sub\deep\c.txt", "ccc".to_owned()),
            (r"sub\deep\d.txt", String::new()),
            (r"other\e.txt", "e".repeat(5000)),
        ] {
            self.file(&format!(r"C:\in\{name}"), &content);
        }
        self.disk.add_dir(&at(r"C:\in\empty"));
        self.disk.edit(&at(r"C:\in\sub"), |e| {
            e.modified = Time::from_unix(1_000, 0)
        });
    }

    pub fn file(&self, path: &str, content: &str) {
        self.disk.add_file(&at(path), content);
        self.disk.edit(&at(path), |e| {
            e.modified = Time::from_unix(1_600_000_000, 0)
        });
    }

    pub fn dated(&self, path: &str, content: &str, day: i64) {
        self.disk.add_file(&at(path), content);
        self.disk
            .edit(&at(path), |e| e.modified = Time::from_unix(day * 86_400, 0));
    }

    /// Makes everything as old as that, with a day more for each item.
    pub fn created_long_ago(&self) {
        for (day, path) in self.disk.tree().iter().enumerate() {
            let created = Time::from_unix((1_000 + day as i64) * 86_400, 0);
            self.disk.edit(&at(path), |e| e.created = created);
        }
    }

    /// When every item outside the bin was created, by its path.
    pub fn created(&self) -> BTreeMap<String, Time> {
        let paths = self.everything().into_iter().map(|(path, _)| path);
        paths
            .map(|path| (path.clone(), self.disk.stat(&at(&path)).unwrap().created))
            .collect()
    }

    pub fn text(&self, path: &str) -> Option<String> {
        self.disk
            .content(&at(path))
            .map(|c| String::from_utf8(c).unwrap())
    }

    /// Every file with its content and every folder, without the bin.
    pub fn everything(&self) -> Everything {
        self.disk
            .tree()
            .into_iter()
            .filter(|path| !path.contains("$Recycle"))
            .map(|path| {
                let content = self.disk.content(&at(&path));
                (path, content)
            })
            .collect()
    }

    /// The paths below a folder.
    pub fn below(&self, folder: &str) -> Vec<String> {
        let prefix = format!(r"{folder}\");
        self.disk
            .tree()
            .iter()
            .filter_map(|path| Some(path.strip_prefix(&prefix)?.to_owned()))
            .collect()
    }

    pub fn run(&self, request: Request) -> Outcome {
        let job = self.engine.start(request);
        self.ends(&job)
    }

    /// Waits for the end, and fails if the job asks instead.
    pub fn ends(&self, job: &Job) -> Outcome {
        let phase = job.wait_for(LONG);
        assert!(phase.is_over(), "{phase:?} {:?}", job.questions());
        job.wait()
    }

    /// Waits until the job asks, and fails if it ends instead.
    pub fn asks(&self, job: &Job) -> Vec<Question> {
        assert_eq!(
            job.wait_for(LONG),
            Phase::NeedsAnswer,
            "{:?}",
            job.outcome()
        );
        job.questions()
    }

    pub fn undo(&self) -> Outcome {
        let job = self.engine.undo().expect("something to undo");
        // Copies on a disk without a bin.
        while job.wait_for(LONG) == Phase::NeedsAnswer {
            for question in job.questions() {
                assert_eq!(problem(&question).kind, ProblemKind::NoRecycleBin);
                job.answer(question.id, Answer::DeletePermanently);
            }
        }
        self.ends(&job)
    }

    pub fn redo(&self) -> Outcome {
        self.ends(&self.engine.redo().expect("something to redo"))
    }
}

pub fn problem(question: &Question) -> Problem {
    match &question.ask {
        Ask::Problem(problem) => problem.clone(),
        _ => panic!("no problem: {question:?}"),
    }
}

pub fn conflict(question: &Question) -> Conflict {
    match &question.ask {
        Ask::Conflict(conflict) => conflict.clone(),
        _ => panic!("no conflict: {question:?}"),
    }
}

pub fn entry(lab: &Lab, path: &str) -> Entry {
    lab.disk.stat(&at(path)).unwrap()
}
